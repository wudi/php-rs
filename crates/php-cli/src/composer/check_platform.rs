use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;
use serde_json::Value;

use super::{
    Result, constraint::Constraint, install, lockfile::is_platform, platform_install, version,
};

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let (mut lock, mut no_dev, mut json) = (false, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer check-platform-reqs [--lock] [--no-dev] [--format text|json]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("--lock") => lock = true,
            Some("--no-dev") => no_dev = true,
            Some("--no-ansi" | "--no-interaction" | "-n" | "--no-plugins" | "--no-scripts") => {}
            Some("-d" | "--working-dir") => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(value) if value.starts_with("--working-dir=") => {
                directory = value["--working-dir=".len()..].into();
            }
            Some("--format" | "-f") => {
                let format = args.next().ok_or("missing output format")?;
                json = parse_format(format.to_str().unwrap_or_default())?;
            }
            Some(value) if value.starts_with("--format=") => {
                json = parse_format(&value["--format=".len()..])?;
            }
            _ => {
                return Err(format!(
                    "unsupported check-platform-reqs option: {}",
                    arg.to_string_lossy()
                )
                .into());
            }
        }
    }
    let root = directory.canonicalize()?;
    let manifest = install::read_json(&root.join("composer.json"))?;
    let installed = if lock {
        Value::Null
    } else {
        let vendor = install::vendor_directory(&manifest)?;
        read_optional_json(&root.join(vendor).join("composer/installed.json"))?
            .unwrap_or(Value::Null)
    };
    let installed_packages = installed
        .as_array()
        .or_else(|| installed["packages"].as_array());
    let scope = if no_dev { "non-dev " } else { "" };
    let locked;
    let mut skip = HashSet::new();
    let packages: Vec<_> = if let Some(packages) =
        installed_packages.filter(|packages| !packages.is_empty())
    {
        if no_dev {
            skip.extend(
                installed["dev-package-names"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
        }
        eprintln!("Checking {scope}platform requirements for packages in the vendor dir");
        packages.iter().collect()
    } else {
        if lock {
            eprintln!("Checking {scope}platform requirements using the lock file");
        } else {
            eprintln!(
                "No vendor dir present, checking {scope}platform requirements from the lock file"
            );
        }
        locked = read_optional_json(&root.join("composer.lock"))?
            .ok_or("No lockfile found. Unable to read locked packages")?;
        let mut packages: Vec<_> = locked["packages"]
            .as_array()
            .ok_or("invalid lock file packages")?
            .iter()
            .collect();
        if !no_dev {
            packages.extend(
                locked["packages-dev"]
                    .as_array()
                    .ok_or("The lock file does not contain require-dev information")?,
            );
        }
        packages
    };
    let mut requirements = BTreeMap::new();
    if !no_dev {
        collect_requirements(&manifest, "require-dev", &mut requirements)?;
    }
    for package in packages.iter().copied().chain([&manifest]) {
        if package["name"]
            .as_str()
            .is_none_or(|name| !skip.contains(name))
        {
            collect_requirements(package, "require", &mut requirements)?;
        }
    }
    let runtime = actual_platform(requirements.keys().any(|name| name.starts_with("lib-")));
    let mut rows = Vec::new();
    let mut exit_code = 0;
    for (name, links) in requirements {
        let mut candidates = Vec::new();
        for package in packages.iter().copied().chain([&manifest]) {
            if let Some(candidate) = provider(package, &name)? {
                candidates.push(candidate);
            }
        }
        if let Some(pretty) = runtime.get(&name)
            && let Some(normalized) = version::normalize(pretty)
        {
            candidates.push((pretty.clone(), Constraint::exact(normalized), None));
        }
        if candidates.is_empty() {
            rows.push(Row::new(
                &name,
                "n/a".into(),
                "missing",
                Some(links[0].clone()),
                None,
            ));
            exit_code = 2;
            continue;
        }
        let mut failed = Vec::new();
        for (pretty, constraint, provider) in candidates {
            if let Some(link) = links
                .iter()
                .find(|link| !link.range.intersects(&constraint))
            {
                failed.push(Row::new(
                    &name,
                    pretty,
                    "failed",
                    Some(link.clone()),
                    provider,
                ));
            } else {
                failed.clear();
                rows.push(Row::new(&name, pretty, "success", None, provider));
                break;
            }
        }
        if !failed.is_empty() {
            exit_code = exit_code.max(1);
            rows.extend(failed);
        }
    }
    if json {
        let out = io::stdout().lock();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut serializer = serde_json::Serializer::with_formatter(out, formatter);
        rows.serialize(&mut serializer)?;
        serializer.into_inner().write_all(b"\n")?;
    } else {
        print_table(&rows);
    }
    Ok(ExitCode::from(exit_code))
}

fn parse_format(value: &str) -> Result<bool> {
    match value {
        "json" => Ok(true),
        "text" => Ok(false),
        _ => Err(format!("invalid format {value}; expected text or json").into()),
    }
}

fn read_optional_json(path: &Path) -> Result<Option<Value>> {
    match fs::read(path) {
        Ok(bytes) => {
            let value = serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            Ok(Some(value))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Serialize)]
struct Requirement<'a> {
    source: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    target: String,
    constraint: &'a str,
    #[serde(skip)]
    range: Constraint,
}

#[derive(Serialize)]
struct Row<'a> {
    name: String,
    version: String,
    status: &'static str,
    failed_requirement: Option<Requirement<'a>>,
    provider: Option<String>,
}

impl<'a> Row<'a> {
    fn new(
        name: &str,
        version: String,
        status: &'static str,
        failed_requirement: Option<Requirement<'a>>,
        provider: Option<String>,
    ) -> Self {
        Self {
            name: name.into(),
            version,
            status,
            failed_requirement,
            provider,
        }
    }
}

fn parse_link(package: &Value, constraint: &str) -> Result<Constraint> {
    let version = if constraint == "self.version" {
        package["version"].as_str().unwrap_or("1.0.0")
    } else {
        constraint
    };
    Constraint::parse(version)
        .ok_or_else(|| format!("invalid platform requirement {constraint}").into())
}

fn collect_requirements<'a>(
    package: &'a Value,
    section: &str,
    requirements: &mut BTreeMap<String, Vec<Requirement<'a>>>,
) -> Result<()> {
    let source = package["name"].as_str().unwrap_or("__root__");
    let kind = if section == "require-dev" {
        "requires (for development)"
    } else {
        "requires"
    };
    for (name, constraint) in package[section]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| is_platform(name))
    {
        let name = name.to_ascii_lowercase();
        let text = constraint
            .as_str()
            .ok_or("platform requirement must be a string")?;
        requirements
            .entry(name.clone())
            .or_default()
            .push(Requirement {
                source,
                kind,
                target: name,
                constraint: text,
                range: parse_link(package, text)?,
            });
    }
    Ok(())
}

fn provider(package: &Value, name: &str) -> Result<Option<(String, Constraint, Option<String>)>> {
    let provided = ["replace", "provide"].into_iter().find_map(|section| {
        package[section]
            .as_object()?
            .iter()
            .find_map(|(target, version)| target.eq_ignore_ascii_case(name).then_some(version))
    });
    let Some(provided) = provided else {
        return Ok(None);
    };
    let pretty = provided
        .as_str()
        .ok_or("platform provider constraint must be a string")?;
    let source = package["name"].as_str().unwrap_or("__root__");
    Ok(Some((
        pretty.to_owned(),
        parse_link(package, pretty)?,
        Some(format!("provided by {source}")),
    )))
}

fn actual_platform(libraries: bool) -> BTreeMap<String, String> {
    let mut platform = platform_install::actual_versions();
    platform.remove("ext-core");
    platform.remove("ext-standard");
    if libraries {
        platform.extend(
            php_engine::builtins::phpinfo::platform_library_versions()
                .into_iter()
                .filter(|(_, version)| !version.is_empty())
                .map(|(name, version)| (name.into(), version)),
        );
        platform.insert("lib-curl".into(), curl::Version::get().version().into());
    }
    platform
}

fn print_table(rows: &[Row<'_>]) {
    let mut widths = [0; 5];
    let table: Vec<_> = rows
        .iter()
        .map(|row| {
            let describe = |normalized: bool| {
                row.failed_requirement
                    .as_ref()
                    .map(|link| {
                        let constraint = if normalized {
                            link.range.normalized_display()
                        } else {
                            link.constraint.to_owned()
                        };
                        format!(
                            "{} {} {} ({constraint})",
                            link.source, link.kind, link.target
                        )
                    })
                    .unwrap_or_default()
            };
            let status = row.provider.as_ref().map_or_else(
                || row.status.into(),
                |provider| format!("{} {provider}", row.status),
            );
            let cells = [
                row.name.clone(),
                row.version.clone(),
                describe(true),
                describe(false),
                status,
            ];
            for (width, cell) in widths.iter_mut().zip(&cells) {
                *width = (*width).max(cell.chars().count());
            }
            cells
        })
        .collect();
    for row in table {
        for (cell, width) in row.iter().zip(widths) {
            print!("{cell:width$} ");
        }
        println!();
    }
}
