use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufWriter, Write as _};
use std::path::Path;

use super::{Result, install::Package, lockfile::is_platform, relative_path, update, version};

type Fields = Vec<(&'static str, Value)>;

pub(super) fn install_path(name: &str) -> String {
    let relative = relative_path(Path::new("composer"), Path::new(name));
    if relative.starts_with("..") {
        relative.to_string_lossy().into_owned()
    } else {
        format!("./{}", relative.display())
    }
}

fn package_path(package: &Package) -> Option<String> {
    (!package.is_metapackage()).then(|| install_path(&package.name))
}

fn inventory_fields(package: &Package) -> [(&'static str, Option<Value>); 4] {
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
            Some(package_path(package).map_or(Value::Null, Value::String)),
        ),
    ]
}

fn inventory(packages: &[Package], dev: bool) -> Value {
    let entries = packages
        .iter()
        .map(|package| {
            let mut metadata = package.metadata.clone();
            for (key, value) in inventory_fields(package) {
                match value {
                    Some(value) => {
                        metadata.insert(key.into(), value);
                    }
                    None => {
                        metadata.remove(key);
                    }
                }
            }
            Value::Object(metadata)
        })
        .collect();
    let dev_packages = packages
        .iter()
        .filter(|package| package.dev)
        .map(|package| Value::String(package.name.clone()))
        .collect();
    Value::Object(Map::from_iter([
        ("packages".into(), Value::Array(entries)),
        ("dev".into(), Value::Bool(dev)),
        ("dev-package-names".into(), Value::Array(dev_packages)),
    ]))
}

pub(super) fn inventory_matches(previous: &Value, packages: &[Package], dev: bool) -> bool {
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
            let fields = inventory_fields(package);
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

pub(super) fn write_inventory(
    directory: &Path,
    vendor_dir: &Path,
    manifest: &Value,
    lock: &Value,
    packages: &[Package],
    dev: bool,
) -> Result<()> {
    fs::create_dir_all(directory)?;
    let mut output = BufWriter::new(File::create(directory.join("installed.json"))?);
    serde_json::to_writer_pretty(&mut output, &inventory(packages, dev))?;
    output.write_all(b"\n")?;
    output.flush()?;

    write_versions(directory, vendor_dir, manifest, lock, packages, dev)
}

pub(super) fn write_versions(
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
                ("install_path", json!(package_path(package))),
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
        if let Some(values) = existing.as_array_mut() {
            if !values.iter().any(|v| v.as_str() == Some(value)) {
                values.push(json!(value));
            }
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
