use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::{
    Result,
    install::Package,
    lockfile::{Json, is_platform},
    relative_path, update, version,
};

type Fields = Vec<(&'static str, Value)>;

pub(super) fn install_path(path: &Path) -> String {
    let relative = relative_path(Path::new("composer"), path);
    if relative.starts_with("..") {
        relative.to_string_lossy().into_owned()
    } else {
        format!("./{}", relative.display())
    }
}

fn package_path(package: &Package, root: &Path, vendor_dir: &Path) -> Option<String> {
    package.inventory_install_path(root, vendor_dir)
}

fn inventory_fields(
    package: &Package,
    root: &Path,
    vendor_dir: &Path,
) -> [(&'static str, Option<Value>); 4] {
    [
        (
            "version_normalized",
            Some(Value::String(package.normalized.clone())),
        ),
        (
            "type",
            Some(
                package
                    .metadata
                    .get("type")
                    .cloned()
                    .unwrap_or_else(|| Value::String("library".into())),
            ),
        ),
        (
            "installation-source",
            package
                .installation_source()
                .map(|source| Value::String(source.into())),
        ),
        (
            "install-path",
            Some(package_path(package, root, vendor_dir).map_or(Value::Null, Value::String)),
        ),
    ]
}

// ArrayDumper emits package fields in this order. The filesystem repository
// appends install-path after dumping the package.
const PACKAGE_FIELDS: &[&str] = &[
    "name",
    "version",
    "version_normalized",
    "target-dir",
    "source",
    "dist",
    "require",
    "conflict",
    "provide",
    "replace",
    "require-dev",
    "suggest",
    "time",
    "published-time",
    "default-branch",
    "bin",
    "type",
    "extra",
    "installation-source",
    "autoload",
    "autoload-dev",
    "notification-url",
    "include-path",
    "php-ext",
    "archive",
    "scripts",
    "license",
    "authors",
    "description",
    "homepage",
    "keywords",
    "repositories",
    "support",
    "funding",
    "abandoned",
    "minimum-stability",
    "transport-options",
];

fn inventory(
    root: &Path,
    vendor_dir: &Path,
    packages: &[Package],
    dev: bool,
    layout: Option<&Json>,
) -> Json {
    let ordered: HashMap<_, _> = ["packages", "packages-dev"]
        .into_iter()
        .filter_map(|key| match layout?.get(key)? {
            Json::List(packages) => Some(packages),
            _ => None,
        })
        .flatten()
        .filter_map(|package| match package.get("name")? {
            Json::Text(name) => Some((name.as_str(), package)),
            _ => None,
        })
        .collect();
    let entries = packages.iter().map(|package| {
        let name = package.metadata.get("name").and_then(Value::as_str);
        let layout = name.and_then(|name| ordered.get(name).copied()).filter(|layout| {
            matches!(layout.get("version"), Some(Json::Text(version)) if version == &package.version)
        });
        let managed = inventory_fields(package, root, vendor_dir);
        let mut fields = IndexMap::new();
        for &key in PACKAGE_FIELDS {
            let value = match managed.iter().find(|(field, _)| *field == key) {
                Some((_, value)) => value.as_ref(),
                None => package.metadata.get(key),
            };
            if let Some(value) = value {
                fields.insert(key.into(), inventory_value(key, value, layout.and_then(|item| item.get(key))));
            }
        }
        for (key, value) in &package.metadata {
            if key != "install-path" && !PACKAGE_FIELDS.contains(&key.as_str()) {
                fields.insert(key.clone(), ordered_value(value, layout.and_then(|item| item.get(key))));
            }
        }
        fields.insert("install-path".into(), ordered_value(
            managed[3].1.as_ref().expect("installed package has an install-path field"), None
        ));
        Json::Object(fields)
    }).collect();
    let dev_packages = packages
        .iter()
        .filter(|package| package.dev)
        .map(|package| Json::Text(package.name.clone()))
        .collect();
    Json::Object(IndexMap::from([
        ("packages".into(), Json::List(entries)),
        ("dev".into(), Json::Bool(dev)),
        ("dev-package-names".into(), Json::List(dev_packages)),
    ]))
}

fn inventory_value(key: &str, value: &Value, layout: Option<&Json>) -> Json {
    let first: &[&str] = match key {
        "source" => &["type", "url", "reference", "mirrors"],
        "dist" => &["type", "url", "reference", "shasum", "mirrors"],
        "archive" => &["name", "exclude"],
        "require" | "conflict" | "provide" | "replace" | "require-dev" | "suggest" => {
            return ordered_value(value, None);
        }
        _ => return ordered_value(value, layout),
    };
    let value = ordered_value(value, layout);
    let Json::Object(mut fields) = value else {
        return value;
    };
    let mut canonical = IndexMap::with_capacity(fields.len());
    for &key in first {
        if let Some((name, value)) = fields.shift_remove_entry(key) {
            canonical.insert(name, value);
        }
    }
    canonical.extend(fields);
    Json::Object(canonical)
}

// Use the original JSON only as an ordering hint. Package data comes from the
// validated installation plan and includes the actual installation source.
fn ordered_value(value: &Value, layout: Option<&Json>) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(value) => Json::Bool(*value),
        Value::Number(value) => {
            if let Some(number) = value.as_i64() {
                Json::Integer(number)
            } else if let Some(number) = value.as_u64() {
                Json::Unsigned(number)
            } else {
                Json::Float(value.as_f64().expect("JSON number"))
            }
        }
        Value::String(value) => Json::Text(value.clone()),
        Value::Array(values) => Json::List(
            values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let entry = match layout {
                        Some(Json::List(values)) => values.get(index),
                        _ => None,
                    };
                    ordered_value(value, entry)
                })
                .collect(),
        ),
        Value::Object(values) => {
            let mut ordered = IndexMap::with_capacity(values.len());
            if let Some(Json::Object(layout)) = layout {
                for (key, hint) in layout {
                    if let Some(value) = values.get(key) {
                        ordered.insert(key.clone(), ordered_value(value, Some(hint)));
                    }
                }
            }
            for (key, value) in values {
                if !ordered.contains_key(key) {
                    ordered.insert(key.clone(), ordered_value(value, None));
                }
            }
            Json::Object(ordered)
        }
    }
}

pub(super) fn inventory_matches(
    root: &Path,
    vendor_dir: &Path,
    previous: &Value,
    packages: &[Package],
    dev: bool,
) -> bool {
    let (Some(entries), Some(dev_names)) = (
        previous["packages"].as_array(),
        previous["dev-package-names"].as_array(),
    ) else {
        return false;
    };
    previous.as_object().is_some_and(|fields| fields.len() == 3)
        && previous["dev"] == dev
        && dev_names.iter().map(Value::as_str).eq(packages
            .iter()
            .filter(|package| package.dev)
            .map(|package| Some(package.name.as_str())))
        && entries.len() == packages.len()
        && entries.iter().zip(packages).all(|(entry, package)| {
            let Some(entry) = entry.as_object() else {
                return false;
            };
            let fields = inventory_fields(package, root, vendor_dir);
            let mut expected_len = package.metadata.len();
            for (key, value) in &fields {
                if entry.get(*key) != value.as_ref() {
                    return false;
                }
                expected_len -= usize::from(package.metadata.contains_key(*key));
                expected_len += usize::from(value.is_some());
            }
            entry.len() == expected_len
                && package.metadata.iter().all(|(key, value)| {
                    fields.iter().any(|(managed, _)| key == managed)
                        || entry.get(key) == Some(value)
                })
        })
}

const LOCK_TOP_FIELDS: &[&str] = &[
    "_readme",
    "content-hash",
    "packages",
    "packages-dev",
    "aliases",
    "minimum-stability",
    "stability-flags",
    "prefer-stable",
    "prefer-lowest",
    "platform",
    "platform-dev",
    "platform-overrides",
    "plugin-api-version",
];

// Matches Composer\Package\Locker::setLockData + ArrayDumper + JsonFile::encode:
// 4-space indent, canonical top-level and per-package key order, `time` and
// `published-time` moved after the other package fields, and sorted link maps.
pub(super) fn format_lock(lock: &Value) -> Result<Vec<u8>> {
    let Some(object) = lock.as_object() else {
        return Err("lock file must be a JSON object".into());
    };
    let mut fields = IndexMap::with_capacity(object.len());
    for &key in LOCK_TOP_FIELDS {
        let Some(value) = object.get(key) else {
            continue;
        };
        let formatted = match key {
            "packages" | "packages-dev" => match value {
                Value::Array(items) => {
                    Json::List(items.iter().map(format_locked_package).collect())
                }
                other => ordered_value(other, None),
            },
            "stability-flags" | "platform" | "platform-dev" => ordered_sorted_object(value),
            _ => ordered_value(value, None),
        };
        fields.insert(key.into(), formatted);
    }
    for (key, value) in object {
        if !LOCK_TOP_FIELDS.contains(&key.as_str()) {
            fields.insert(key.clone(), ordered_value(value, None));
        }
    }
    Json::Object(fields).to_pretty_bytes()
}

fn format_locked_package(value: &Value) -> Json {
    let Some(map) = value.as_object() else {
        return ordered_value(value, None);
    };
    let mut fields = IndexMap::with_capacity(map.len());
    for &key in PACKAGE_FIELDS {
        if matches!(
            key,
            "version_normalized" | "installation-source" | "time" | "published-time"
        ) {
            continue;
        }
        if let Some(entry) = map.get(key) {
            fields.insert(key.into(), inventory_value(key, entry, None));
        }
    }
    for (key, entry) in map {
        if !matches!(
            key.as_str(),
            "version_normalized" | "installation-source" | "time" | "published-time"
        ) && !PACKAGE_FIELDS.contains(&key.as_str())
        {
            fields.insert(key.clone(), ordered_value(entry, None));
        }
    }
    for key in ["time", "published-time"] {
        if let Some(entry) = map.get(key) {
            fields.insert(key.into(), ordered_value(entry, None));
        }
    }
    Json::Object(fields)
}

fn ordered_sorted_object(value: &Value) -> Json {
    let Some(map) = value.as_object() else {
        return ordered_value(value, None);
    };
    let mut keys: Vec<_> = map.keys().collect();
    keys.sort_unstable();
    let mut ordered = IndexMap::with_capacity(map.len());
    for key in keys {
        ordered.insert(key.clone(), ordered_value(&map[key], None));
    }
    Json::Object(ordered)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Inventory generation takes the transaction and manifest metadata"
)]
pub(super) fn write_inventory(
    root: &Path,
    directory: &Path,
    vendor_dir: &Path,
    manifest: &Value,
    lock: &Value,
    packages: &[Package],
    dev: bool,
    layout_path: Option<&Path>,
) -> Result<()> {
    fs::create_dir_all(directory)?;
    let layout = layout_path
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok());
    let output = inventory(root, vendor_dir, packages, dev, layout.as_ref()).to_pretty_bytes()?;
    fs::write(directory.join("installed.json"), output)?;

    write_versions(root, directory, vendor_dir, manifest, lock, packages, dev)
}

pub(super) fn write_versions(
    root_dir: &Path,
    directory: &Path,
    vendor_dir: &Path,
    manifest: &Value,
    lock: &Value,
    packages: &[Package],
    dev: bool,
) -> Result<()> {
    let root_name = manifest["name"]
        .as_str()
        .unwrap_or("__root__")
        .to_ascii_lowercase();
    let root_version = manifest["version"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| std::env::var("COMPOSER_ROOT_VERSION").ok())
        .unwrap_or_else(|| "1.0.0+no-version-set".into());
    let normalized = version::normalize(&root_version).ok_or("invalid root package version")?;
    let root_path = "../".repeat(vendor_dir.components().count() + 1);
    let mut root = vec![
        ("name", json!(root_name)),
        ("pretty_version", json!(root_version)),
        ("version", json!(normalized)),
        ("reference", manifest["source"]["reference"].clone()),
        (
            "type",
            json!(manifest["type"].as_str().unwrap_or("library")),
        ),
        ("install_path", json!(root_path)),
        ("aliases", json!([])),
    ];
    let mut versions = BTreeMap::new();
    let mut root_entry = root[1..].to_vec();
    root_entry.push(("dev_requirement", json!(false)));
    versions.insert(root_name.clone(), root_entry);
    root.push(("dev", json!(dev)));

    for package in packages {
        let reference = |source| {
            package
                .metadata
                .get(source)
                .and_then(|entry| entry["reference"].as_str())
        };
        let reference = package
            .installation_source()
            .and_then(reference)
            .or_else(|| reference("source").filter(|value| !value.is_empty()))
            .or_else(|| reference("dist").filter(|value| !value.is_empty()));
        versions.insert(
            package.name.clone(),
            vec![
                ("pretty_version", json!(package.version)),
                ("version", json!(package.normalized)),
                ("reference", json!(reference)),
                (
                    "type",
                    json!(
                        package
                            .metadata
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("library")
                    ),
                ),
                (
                    "install_path",
                    json!(package_path(package, root_dir, vendor_dir)),
                ),
                ("aliases", json!([])),
                ("dev_requirement", json!(package.dev)),
            ],
        );
    }
    for package in packages {
        add_virtual_versions(
            &mut versions,
            &package.metadata,
            &package.version,
            package.dev,
        );
    }
    add_virtual_versions(
        &mut versions,
        manifest.as_object().expect("validated manifest"),
        &root_version,
        false,
    );

    if let Some(aliases) = lock["aliases"].as_array() {
        for alias in aliases {
            if let (Some(name), Some(pretty)) = (alias["package"].as_str(), alias["alias"].as_str())
                && let Ok(index) =
                    packages.binary_search_by(|package| package.name.as_str().cmp(name))
            {
                let package = &packages[index];
                add_value(
                    versions.get_mut(name).expect("installed package"),
                    "aliases",
                    pretty,
                );
                add_virtual_versions(&mut versions, &package.metadata, pretty, package.dev);
            }
        }
    }

    let mut php = String::from("<?php return array(\n    'root' => ");
    write_fields(&mut php, &root);
    php.push_str("    'versions' => array(\n");
    for (name, fields) in versions {
        writeln!(php, "        {} => array(", php_string(&name))?;
        write_entries(&mut php, &fields, "            ");
        php.push_str("        ),\n");
    }
    php.push_str("    ),\n);\n");
    for (file, contents) in [
        (
            "InstalledVersions.php",
            include_bytes!("runtime/InstalledVersions.php").as_slice(),
        ),
        ("installed.php", php.as_bytes()),
    ] {
        let path = directory.join(file);
        if !fs::read(&path).is_ok_and(|old| old == contents) {
            update::write_file(&path, contents)?;
        }
    }
    Ok(())
}

fn add_virtual_versions(
    versions: &mut BTreeMap<String, Fields>,
    package: &Map<String, Value>,
    pretty: &str,
    dev: bool,
) {
    for (source, output) in [("replace", "replaced"), ("provide", "provided")] {
        if let Some(links) = package.get(source).and_then(Value::as_object) {
            for (name, constraint) in links {
                let Some(constraint) = constraint.as_str() else {
                    continue;
                };
                if is_platform(name) {
                    continue;
                }
                let fields = versions
                    .entry(name.to_ascii_lowercase())
                    .or_insert_with(|| vec![("dev_requirement", json!(dev))]);
                if !dev
                    && let Some((_, flag)) =
                        fields.iter_mut().find(|(key, _)| *key == "dev_requirement")
                {
                    *flag = json!(false);
                }
                add_value(
                    fields,
                    output,
                    if constraint == "self.version" {
                        pretty
                    } else {
                        constraint
                    },
                );
            }
        }
    }
}

fn add_value(fields: &mut Fields, key: &'static str, value: &str) {
    if let Some((_, existing)) = fields.iter_mut().find(|(name, _)| *name == key) {
        if let Some(values) = existing.as_array_mut()
            && !values.iter().any(|v| v.as_str() == Some(value))
        {
            values.push(json!(value));
        }
    } else {
        fields.push((key, json!([value])));
    }
}

pub(super) fn php_string(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn write_fields(php: &mut String, fields: &Fields) {
    php.push_str("array(\n");
    write_entries(php, fields, "        ");
    php.push_str("    ),\n");
}

fn write_entries(php: &mut String, fields: &Fields, indent: &str) {
    for (key, value) in fields {
        write!(php, "{indent}'{key}' => ").unwrap();
        match value {
            Value::String(value) if *key == "install_path" => {
                write!(php, "__DIR__ . {}", php_string(&format!("/{value}"))).unwrap();
            }
            Value::String(value) => php.push_str(&php_string(value)),
            Value::Array(values) if values.is_empty() => php.push_str("array()"),
            Value::Array(values) => {
                php.push_str("array(\n");
                let mut values: Vec<_> = values.iter().filter_map(Value::as_str).collect();
                values.sort_by(|a, b| {
                    php_engine::builtins::string::strnatcmp_ex(a.as_bytes(), b.as_bytes(), false)
                        .cmp(&0)
                });
                for (index, value) in values.into_iter().enumerate() {
                    writeln!(php, "{indent}    {index} => {},", php_string(value)).unwrap();
                }
                write!(php, "{indent})").unwrap();
            }
            other => write!(php, "{other}").unwrap(),
        }
        php.push_str(",\n");
    }
}
