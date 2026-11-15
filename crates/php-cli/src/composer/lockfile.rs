use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write};
use std::sync::LazyLock;

use indexmap::IndexMap;
use md5::{Digest, Md5};
use regex::Regex;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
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

enum Json {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    Text(String),
    List(Vec<Json>),
    Object(IndexMap<String, Json>),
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
    fn encode(&self, output: &mut String) {
        match self {
            Self::Null => output.push_str("null"),
            Self::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
            Self::Integer(value) => write!(output, "{value}").unwrap(),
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

fn content_hash(source: &[u8]) -> Result<String> {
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

pub(super) fn missing(manifest: &Value, lock: &Value, dev: bool) -> Vec<String> {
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
    missing
}

struct Candidate {
    constraint: Option<Constraint>,
    description: String,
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
    let pretty = root_version
        .as_deref()
        .or_else(|| package["version"].as_str());
    let mut versions = vec![(
        pretty.unwrap_or("1.0.0+no-version-set"),
        package["version_normalized"].as_str(),
    )];
    if !root && let Some(aliases) = lock["aliases"].as_array() {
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
