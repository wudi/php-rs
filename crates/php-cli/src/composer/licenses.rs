use std::cmp::Reverse;
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use indexmap::IndexMap;
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use super::{Result, install, lockfile::Json, show, update, version};

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut format = "text".to_owned();
    let (mut locked, mut no_dev) = (false, false);
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .ok_or("Composer licenses argument must be UTF-8")?;
        match arg {
            "-h" | "--help" => {
                println!(
                    "Usage: php-rs composer licenses [--format text|json|summary] [--locked] [--no-dev]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "--locked" => locked = true,
            "--no-dev" => no_dev = true,
            "-f" | "--format" => {
                format = args
                    .next()
                    .ok_or("missing licenses format")?
                    .into_string()
                    .map_err(|_| "licenses format must be UTF-8")?;
            }
            "-d" | "--working-dir" => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            "--no-ansi" | "--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" => {}
            arg if arg.starts_with("--format=") => format = arg["--format=".len()..].into(),
            arg if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into();
            }
            _ => return Err(format!("unsupported licenses argument: {arg}").into()),
        }
    }
    let directory = directory.canonicalize()?;
    let root = install::read_json(&directory.join("composer.json"))?;
    let snapshot = if locked {
        let invalid = "Valid composer.json and composer.lock files are required to run this command with --locked";
        if root["config"]["lock"] == false {
            return Err(invalid.into());
        }
        let lock = install::read_json(&directory.join("composer.lock")).map_err(|_| invalid)?;
        if !lock["packages"].is_array() {
            return Err(invalid.into());
        }
        if !no_dev && !lock["packages-dev"].is_array() {
            return Err("The lock file does not contain require-dev information, run install with the --no-dev option or delete it and run composer update to generate a new lock file.".into());
        }
        lock
    } else {
        let vendor = directory.join(install::configured_vendor_directory(&root));
        update::read_optional(&vendor.join("composer/installed.json"))?
            .map(|bytes| serde_json::from_slice::<Value>(&bytes))
            .transpose()?
            .unwrap_or(Value::Null)
    };
    let mut packages: Vec<_> = snapshot
        .as_array()
        .or_else(|| snapshot["packages"].as_array())
        .into_iter()
        .flatten()
        .collect();
    if locked && !no_dev {
        packages.extend(snapshot["packages-dev"].as_array().into_iter().flatten());
    }
    if !locked && no_dev {
        packages = show::production_packages(&root, &packages);
    }
    let root_name = root["name"].as_str().unwrap_or("__root__");
    let root_pretty = root["version"].as_str().map(str::to_owned)
        .or_else(|| env::var("COMPOSER_ROOT_VERSION").ok().filter(|version| !version.is_empty()))
        .unwrap_or_else(|| {
            if root_name != "__root__" {
                eprintln!("Composer could not detect the root package ({root_name}) version, defaulting to '1.0.0'. See https://getcomposer.org/root-version");
            }
            "1.0.0+no-version-set".into()
        });
    let root_alias = branch_alias(&root, &root_pretty);
    let root_row = Row::new(
        root_name,
        root_alias.as_deref().unwrap_or(&root_pretty),
        &root,
    );
    let rows = package_rows(&packages, &snapshot, locked);
    match format.as_str() {
        "text" => print_text(&root_row, &rows),
        "json" => print_json(&root_row, &rows)?,
        "summary" => print_summary(&rows),
        _ => {
            return Err(format!(
                r#"Unsupported format "{format}".  See help for supported formats."#
            )
            .into());
        }
    }
    Ok(ExitCode::SUCCESS)
}

struct Row<'a> {
    name: &'a str,
    version: String,
    licenses: Vec<&'a str>,
}

impl<'a> Row<'a> {
    fn new(name: &'a str, version: &str, package: &'a Value) -> Self {
        let licenses = match &package["license"] {
            Value::Array(licenses) => licenses.iter().filter_map(Value::as_str).collect(),
            Value::String(license) if !license.is_empty() && license != "0" => {
                vec![license.as_str()]
            }
            _ => Vec::new(),
        };
        Self {
            name,
            version: show::full_version_for(package, version),
            licenses,
        }
    }

    fn licenses_text(&self) -> String {
        let joined = self.licenses.join(", ");
        if joined.is_empty() || joined == "0" {
            "none".into()
        } else {
            joined
        }
    }

    fn licenses_json(&self) -> Json {
        Json::List(
            self.licenses
                .iter()
                .map(|license| Json::Text((*license).to_owned()))
                .collect(),
        )
    }
}

fn package_rows<'a>(packages: &[&'a Value], snapshot: &'a Value, locked: bool) -> Vec<Row<'a>> {
    let mut rows = Vec::with_capacity(packages.len());
    let mut by_name = HashMap::new();
    for &package in packages {
        let (Some(name), Some(pretty)) = (package["name"].as_str(), package["version"].as_str())
        else {
            continue;
        };
        if let Some(alias) = branch_alias(package, pretty) {
            rows.push(Row::new(name, &alias, package));
        }
        rows.push(Row::new(name, pretty, package));
        if locked {
            by_name.insert(name.to_ascii_lowercase(), (name, package));
        }
    }
    if locked {
        for alias in snapshot["aliases"].as_array().into_iter().flatten() {
            if let (Some(package), Some(pretty)) =
                (alias["package"].as_str(), alias["alias"].as_str())
                && let Some(&(name, metadata)) = by_name.get(&package.to_ascii_lowercase())
            {
                rows.push(Row::new(name, pretty, metadata));
            }
        }
    }
    rows.sort_by_cached_key(|row| row.name.to_ascii_lowercase());
    rows
}

fn branch_alias(package: &Value, pretty: &str) -> Option<String> {
    if !(pretty.starts_with("dev-") || pretty.ends_with("-dev")) {
        return None;
    }
    if let Some(aliases) = package["extra"]["branch-alias"].as_object() {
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
    if package["default-branch"] == true
        && version::normalize(pretty).is_some_and(|version| version.starts_with("dev-"))
    {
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

fn print_text(root: &Row<'_>, rows: &[Row<'_>]) {
    println!(
        "Name: {}\nVersion: {}\nLicenses: {}\nDependencies:\n",
        root.name,
        root.version,
        root.licenses_text()
    );
    let licenses: Vec<_> = rows.iter().map(Row::licenses_text).collect();
    let data: Vec<_> = std::iter::once(["Name", "Version", "Licenses"])
        .chain(
            rows.iter()
                .zip(&licenses)
                .map(|(row, licenses)| [row.name, row.version.as_str(), licenses.as_str()]),
        )
        .collect();
    let mut widths = [0; 3];
    for cells in &data {
        for (width, cell) in widths.iter_mut().zip(cells) {
            *width = (*width).max(cell.width());
        }
    }
    for cells in data {
        println!(
            "{} {} {} ",
            pad(cells[0], widths[0]),
            pad(cells[1], widths[1]),
            pad(cells[2], widths[2])
        );
    }
}

fn print_json(root: &Row<'_>, rows: &[Row<'_>]) -> Result<()> {
    let dependencies: IndexMap<_, _> = rows
        .iter()
        .map(|row| {
            (
                row.name.to_owned(),
                Json::Object(IndexMap::from([
                    ("version".into(), Json::Text(row.version.clone())),
                    ("license".into(), row.licenses_json()),
                ])),
            )
        })
        .collect();
    let dependencies = if dependencies.is_empty() {
        Json::List(Vec::new())
    } else {
        Json::Object(dependencies)
    };
    let data = Json::Object(IndexMap::from([
        ("name".into(), Json::Text(root.name.to_owned())),
        ("version".into(), Json::Text(root.version.clone())),
        ("license".into(), root.licenses_json()),
        ("dependencies".into(), dependencies),
    ]));
    io::stdout().lock().write_all(&data.to_pretty_bytes()?)?;
    Ok(())
}

fn print_summary(rows: &[Row<'_>]) {
    let mut counts = IndexMap::<&str, usize>::new();
    for row in rows {
        for &license in if row.licenses.is_empty() {
            &["none"][..]
        } else {
            &row.licenses
        } {
            *counts.entry(license).or_default() += 1;
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| Reverse(*count));
    let name_width = counts
        .iter()
        .map(|(name, _)| name.width())
        .max()
        .unwrap_or(0)
        .max("License".len());
    let count_width = counts
        .first()
        .map_or(0, |(_, count)| count.to_string().len())
        .max("Number of dependencies".len());
    let separator = format!(
        " {} {} ",
        "-".repeat(name_width + 2),
        "-".repeat(count_width + 2)
    );
    println!("{separator}");
    println!(
        "  {}   {}  ",
        pad("License", name_width),
        pad("Number of dependencies", count_width)
    );
    println!("{separator}");
    if !counts.is_empty() {
        for (license, count) in counts {
            println!(
                "  {}   {}  ",
                pad(license, name_width),
                pad(&count.to_string(), count_width)
            );
        }
        println!("{separator}");
    }
    println!();
}

fn pad(value: &str, width: usize) -> String {
    let spaces = width.saturating_sub(value.width());
    format!("{value}{:spaces$}", "")
}
