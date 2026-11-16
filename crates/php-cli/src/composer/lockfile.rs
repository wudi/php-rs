use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use md5::{Digest, Md5};
use regex::Regex;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Serialize, Serializer};
use serde_json::Value;

use super::{Result, constraint::Constraint, version};

const CONTENT_FIELDS: &[&str] = &[
    "name",
    "version",
    "require",
    "require-dev",
    "conflict",
    "replace",
    "provide",
    "minimum-stability",
    "prefer-stable",
    "repositories",
    "extra",
];

pub(super) fn path_for_manifest(manifest: &Path) -> PathBuf {
    if manifest.extension().is_some_and(|ext| ext == "json") {
        manifest.with_extension("lock")
    } else {
        let mut path = manifest.as_os_str().to_owned();
        path.push(".lock");
        path.into()
    }
}

#[derive(Clone)]
pub(super) enum Json {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    Text(String),
    List(Vec<Json>),
    Object(IndexMap<String, Json>),
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_none(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Integer(value) => serializer.serialize_i64(*value),
            Self::Unsigned(value) => serializer.serialize_u64(*value),
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::Text(value) => serializer.serialize_str(value),
            Self::List(values) => values.serialize(serializer),
            Self::Object(entries) => serializer.collect_map(entries),
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Json;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("JSON")
            }

            fn visit_unit<E: de::Error>(self) -> std::result::Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E: de::Error>(self, val: bool) -> std::result::Result<Json, E> {
                Ok(Json::Bool(val))
            }
            fn visit_i64<E: de::Error>(self, val: i64) -> std::result::Result<Json, E> {
                Ok(Json::Integer(val))
            }
            fn visit_u64<E: de::Error>(self, val: u64) -> std::result::Result<Json, E> {
                Ok(i64::try_from(val).map_or(Json::Float(val as f64), Json::Integer))
            }
            fn visit_f64<E: de::Error>(self, val: f64) -> std::result::Result<Json, E> {
                Ok(Json::Float(val))
            }
            fn visit_str<E: de::Error>(self, val: &str) -> std::result::Result<Json, E> {
                Ok(Json::Text(val.to_owned()))
            }
            fn visit_string<E: de::Error>(self, val: String) -> std::result::Result<Json, E> {
                Ok(Json::Text(val))
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> std::result::Result<Json, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = access.next_element()? {
                    values.push(value);
                }
                Ok(Json::List(values))
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut access: A,
            ) -> std::result::Result<Json, A::Error> {
                let mut entries = IndexMap::new();
                while let Some((key, value)) = access.next_entry()? {
                    entries.insert(key, value);
                }
                Ok(Json::Object(entries))
            }
        }
        deserializer.deserialize_any(Ordered)
    }
}

impl Json {
    pub(super) fn to_pretty_bytes(&self) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        self.serialize(&mut serde_json::Serializer::with_formatter(
            &mut output,
            formatter,
        ))?;
        output.push(b'\n');
        Ok(output)
    }

    pub(super) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(entries) => entries.get(key),
            _ => None,
        }
    }

    fn encode(&self, output: &mut String) {
        match self {
            Self::Null => output.push_str("null"),
            Self::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
            Self::Integer(value) => write!(output, "{value}").unwrap(),
            Self::Unsigned(value) => write!(output, "{value}").unwrap(),
            Self::Float(value) => output.push_str(&php_engine::vm::fmt::gcvt(*value, -1, 'e')),
            Self::Text(value) => encode_string(output, value),
            Self::List(values) => encode_list(output, values.iter()),
            Self::Object(entries) => {
                // PHP's associative JSON decoder uses arrays for objects.
                // Sequential zero-based integer keys encode as a JSON list.
                if entries
                    .keys()
                    .enumerate()
                    .all(|(i, key)| key.parse::<usize>() == Ok(i) && *key == i.to_string())
                {
                    encode_list(output, entries.values());
                } else {
                    output.push('{');
                    for (index, (key, value)) in entries.iter().enumerate() {
                        if index > 0 {
                            output.push(',');
                        }
                        encode_string(output, key);
                        output.push(':');
                        value.encode(output);
                    }
                    output.push('}');
                }
            }
        }
    }
}

fn encode_list<'a>(output: &mut String, values: impl Iterator<Item = &'a Json>) {
    output.push('[');
    for (index, value) in values.enumerate() {
        if index > 0 {
            output.push(',');
        }
        value.encode(output);
    }
    output.push(']');
}

fn encode_string(output: &mut String, text: &str) {
    output.push('"');
    for unit in text.encode_utf16() {
        match unit {
            0x22 => output.push_str(r#"\""#),
            0x5c => output.push_str(r"\\"),
            0x2f => output.push_str(r"\/"),
            0x08 => output.push_str(r"\b"),
            0x09 => output.push_str(r"\t"),
            0x0a => output.push_str(r"\n"),
            0x0c => output.push_str(r"\f"),
            0x0d => output.push_str(r"\r"),
            0x20..=0x7f => output.push(char::from(unit as u8)),
            _ => write!(output, "\\u{unit:04x}").unwrap(),
        }
    }
    output.push('"');
}

pub(super) fn content_hash(source: &[u8]) -> Result<String> {
    let Json::Object(mut manifest) = serde_json::from_slice(source)? else {
        return Err("composer.json must be a JSON object".into());
    };
    let mut relevant = BTreeMap::new();
    for &name in CONTENT_FIELDS {
        if let Some(value) = manifest.swap_remove(name) {
            relevant.insert(name.to_owned(), value);
        }
    }
    if let Some(Json::Object(mut config)) = manifest.swap_remove("config") {
        let mut selected = IndexMap::new();
        for name in ["platform", "policy"] {
            if let Some(value) = config.swap_remove(name)
                && !matches!(value, Json::Null)
            {
                selected.insert(name.to_owned(), value);
            }
        }
        if !selected.is_empty() {
            relevant.insert("config".into(), Json::Object(selected));
        }
    }
    let mut encoded = String::new();
    Json::Object(relevant.into_iter().collect()).encode(&mut encoded);
    Ok(hex::encode(Md5::digest(encoded.as_bytes())))
}

pub(super) fn is_fresh(source: &[u8], lock: &Value) -> Result<bool> {
    if let Some(hash) = lock["content-hash"]
        .as_str()
        .filter(|hash| !hash.is_empty())
    {
        return Ok(content_hash(source)? == hash);
    }
    Ok(lock["hash"]
        .as_str()
        .is_some_and(|hash| hex::encode(Md5::digest(source)) == hash))
}

pub(super) const MISSING_REQUIREMENT_GUIDANCE: [&str; 3] = [
    "This usually happens when composer files are incorrectly merged or the composer.json file is manually edited.",
    "Read more about correctly resolving merge conflicts https://getcomposer.org/doc/articles/resolving-merge-conflicts.md",
    "and prefer using the \"require\" command over editing the composer.json file directly https://getcomposer.org/doc/03-cli.md#require--r",
];

pub(super) struct LockIndex {
    available: HashMap<String, Vec<Candidate>>,
    pub(super) missing: Vec<String>,
}

pub(super) fn index(manifest: &Value, lock: &Value, dev: bool) -> LockIndex {
    let mut available = HashMap::new();
    let mut missing = Vec::new();
    add_package_names(manifest, lock, &mut available, true);
    for (section, requirement, description) in [
        ("packages", "require", "Required"),
        ("packages-dev", "require-dev", "Required (in require-dev)"),
    ] {
        if section == "packages-dev" && !dev {
            break;
        }
        for package in lock[section].as_array().into_iter().flatten() {
            add_package_names(package, lock, &mut available, false);
        }
        if let Some(links) = manifest[requirement].as_object() {
            for (name, constraint) in links {
                let name = name.to_ascii_lowercase();
                let Some(required) = constraint.as_str().filter(|value| *value != "self.version")
                else {
                    continue;
                };
                if is_platform(&name) {
                    continue;
                }
                let Some(candidates) = available.get(&name) else {
                    missing.push(format!(
                        "- {description} package \"{name}\" is not present in the lock file."
                    ));
                    continue;
                };
                if let Some(requirement) = Constraint::parse(required)
                    && !candidates.iter().any(|candidate| {
                        candidate
                            .constraint
                            .as_ref()
                            .is_none_or(|constraint| requirement.intersects(constraint))
                    })
                {
                    let version = &candidates[0].description;
                    missing.push(format!("- {description} package \"{name}\" is in the lock file as \"{version}\" but that does not satisfy your constraint \"{required}\"."));
                }
            }
        }
    }
    LockIndex { available, missing }
}

struct Candidate {
    constraint: Option<Constraint>,
    description: String,
    owner: String,
    pretty: String,
}

fn add_package_names(
    package: &Value,
    lock: &Value,
    available: &mut HashMap<String, Vec<Candidate>>,
    root: bool,
) {
    let name = package["name"].as_str().unwrap_or("__root__");
    let root_version = root
        .then(|| std::env::var("COMPOSER_ROOT_VERSION").ok())
        .flatten();
    let pretty = package["version"].as_str().or(root_version.as_deref());
    let mut versions = vec![(
        pretty.unwrap_or("1.0.0+no-version-set"),
        package["version_normalized"].as_str(),
    )];
    if !root
        && let Some(aliases) = lock["aliases"]
            .as_array()
            .filter(|aliases| !aliases.is_empty())
    {
        let normalized = pretty.and_then(version::normalize);
        for alias in aliases {
            if alias["package"].as_str() == Some(name)
                && let Some(label) = alias["alias"].as_str()
                && let Some(source) = alias["version"].as_str()
                && (version::normalize(source) == normalized
                    || (source == "9999999-dev"
                        && matches!(pretty, Some("dev-master" | "dev-trunk" | "dev-default"))))
            {
                versions.push((label, alias["alias_normalized"].as_str()));
            }
        }
    }
    if let Some(pretty) = pretty
        && let Some(alias) = package["extra"]["branch-alias"][pretty].as_str()
        && alias.ends_with("-dev")
    {
        versions.push((alias, None));
    }
    for (label, normalized) in versions {
        let exact = || {
            if root && pretty.is_none() {
                return None;
            }
            normalized
                .map(str::to_owned)
                .or_else(|| version::normalize(label))
                .map(Constraint::exact)
        };
        available
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push(Candidate {
                constraint: exact(),
                description: label.into(),
                owner: name.to_ascii_lowercase(),
                pretty: label.into(),
            });
        for (section, status) in [("replace", "replaced"), ("provide", "provided")] {
            if let Some(links) = package[section].as_object() {
                for (target, requirement) in links {
                    let Some(requirement) = requirement.as_str() else {
                        continue;
                    };
                    let constraint = if requirement == "self.version" {
                        exact()
                    } else {
                        Constraint::parse(requirement)
                    };
                    available
                        .entry(target.to_ascii_lowercase())
                        .or_default()
                        .push(Candidate {
                            constraint,
                            description: format!("{status} as {requirement} by {name} {label}"),
                            owner: name.to_ascii_lowercase(),
                            pretty: label.into(),
                        });
                }
            }
        }
    }
}

pub(super) fn is_platform(name: &str) -> bool {
    static PLATFORM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:php(?:-64bit|-ipv6|-zts|-debug)?|hhvm|(?:ext|lib)-[a-z0-9](?:[_.-]?[a-z0-9]+)*|composer(?:-(?:plugin|runtime)-api)?)$").unwrap()
    });
    PLATFORM.is_match(name)
}

pub(super) fn validate_graph(index: LockIndex, manifest: &Value, lock: &Value, dev: bool) -> bool {
    let available = index.available;
    let packages: Vec<_> = ["packages", "packages-dev"]
        .into_iter()
        .take(if dev { 2 } else { 1 })
        .filter_map(|section| lock[section].as_array())
        .flatten()
        .collect();
    let mut fixed = BTreeMap::new();
    let mut exclusive = BTreeMap::<String, BTreeSet<&str>>::new();
    for &package in &packages {
        let name = package["name"].as_str().expect("validated locked package");
        let pretty = package["version"]
            .as_str()
            .expect("validated locked package");
        fixed.insert(name, pretty);
    }
    let mut issues = Vec::new();
    let mut package_missing = false;
    let mut version_mismatch = false;
    let root_name = manifest["name"].as_str().unwrap_or("__root__");
    let root_version = std::env::var("COMPOSER_ROOT_VERSION").ok();
    let root_version = manifest["version"]
        .as_str()
        .or(root_version.as_deref())
        .unwrap_or("1.0.0");

    for package in packages.iter().copied().chain([manifest]) {
        let name = package["name"].as_str().unwrap_or("__root__");
        let root = std::ptr::eq(package, manifest);
        let version = package["version"].as_str().unwrap_or("1.0.0");
        exclusive
            .entry(name.to_ascii_lowercase())
            .or_default()
            .insert(name);
        if let Some(replaces) = package["replace"].as_object() {
            for target in replaces.keys().filter(|target| !is_platform(target)) {
                exclusive
                    .entry(target.to_ascii_lowercase())
                    .or_default()
                    .insert(name);
            }
        }
        if root {
            continue;
        }
        if let Some(links) = package["require"].as_object() {
            for (target, requirement) in links {
                let target = target.to_ascii_lowercase();
                let Some(requirement) = requirement.as_str() else {
                    continue;
                };
                if is_platform(&target) {
                    continue;
                }
                let parsed = if requirement == "self.version" {
                    version::normalize(version).map(Constraint::exact)
                } else {
                    Constraint::parse(requirement)
                };
                let provider = available.get(&target);
                let cause = match provider {
                    None => {
                        package_missing = true;
                        "could not be found in any version, there may be a typo in the package name.".into()
                    }
                    Some(candidates)
                        if parsed.as_ref().is_some_and(|requirement| {
                            !candidates.iter().any(|candidate| {
                                candidate
                                    .constraint
                                    .as_ref()
                                    .is_none_or(|constraint| requirement.intersects(constraint))
                            })
                        }) =>
                    {
                        version_mismatch = true;
                        let candidate = &candidates[0];
                        format!(
                            "found {}[{}] but it does not match the constraint.",
                            candidate.owner, candidate.pretty
                        )
                    }
                    Some(_) => continue,
                };
                issues.push((
                    BTreeSet::from([name]),
                    format!("{name} {version} requires {target} {requirement} -> {cause}"),
                ));
            }
        }
    }
    for package in packages.iter().copied().chain([manifest]) {
        let name = package["name"].as_str().unwrap_or("__root__");
        let version = package["version"].as_str().unwrap_or(root_version);
        let Some(conflicts) = package["conflict"].as_object() else {
            continue;
        };
        for (target, constraint) in conflicts {
            let target = target.to_ascii_lowercase();
            let Some(pretty) = constraint.as_str() else {
                continue;
            };
            let Some(constraint) = Constraint::parse(pretty) else {
                continue;
            };
            if !exclusive.contains_key(&target) {
                continue;
            }
            if let Some(candidates) = available.get(&target) {
                let mut providers = BTreeSet::new();
                for candidate in candidates {
                    if !candidate.owner.eq_ignore_ascii_case(name)
                        && candidate
                            .constraint
                            .as_ref()
                            .is_some_and(|version| constraint.intersects(version))
                        && providers.insert(candidate.owner.as_str())
                    {
                        let owner = if candidate.owner.eq_ignore_ascii_case(root_name) {
                            root_name
                        } else {
                            fixed
                                .keys()
                                .copied()
                                .find(|owner| owner.eq_ignore_ascii_case(&candidate.owner))
                                .expect("locked provider")
                        };
                        issues.push((
                            BTreeSet::from([name, owner]),
                            format!("{name} {version} conflicts with {target} {pretty}."),
                        ));
                    }
                }
            }
        }
    }
    for (target, packages) in exclusive {
        if packages.len() < 2 {
            continue;
        }
        let mut ordered: Vec<_> = packages.iter().copied().collect();
        ordered.sort_by_key(|package| package.eq_ignore_ascii_case(&target));
        let entries = ordered
            .iter()
            .map(|package| {
                format!(
                    "{package}[{}]",
                    fixed.get(package).copied().unwrap_or("1.0.0")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let replacer = ordered[0];
        issues.push((packages, format!("Only one of these can be installed: {entries}. {replacer} replaces {target} and thus cannot coexist with it.")));
    }
    if issues.is_empty() {
        return true;
    }
    eprintln!(
        "Your lock file does not contain a compatible set of packages. Please run composer update."
    );
    for (index, (packages, issue)) in issues.into_iter().enumerate() {
        eprintln!("\n  Problem {}", index + 1);
        if packages.contains(root_name) {
            eprintln!(
                "    - {root_name} is present at version {root_version} and cannot be modified by Composer"
            );
        }
        for name in packages {
            if let Some(version) = fixed.get(name) {
                eprintln!(
                    "    - {name} is locked to version {version} and an update of this package was not requested."
                );
            }
        }
        eprintln!("    - {issue}");
    }
    if package_missing {
        eprintln!(
            "\nPotential causes:\n - A typo in the package name\n - The package is not available in a stable-enough version according to your minimum-stability setting\n   see <https://getcomposer.org/doc/04-schema.md#minimum-stability-root-only> for more details.\n - It's a private package and you forgot to add a custom repository to find it\n\nRead <https://getcomposer.org/doc/articles/troubleshooting.md> for further common problems."
        );
    } else if version_mismatch {
        eprintln!(
            "\nUse the option --with-all-dependencies (-W) to allow upgrades, downgrades and removals for packages currently locked to specific versions."
        );
    }
    false
}
