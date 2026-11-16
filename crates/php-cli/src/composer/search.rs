use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use indexmap::IndexMap;
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::{
    Result, install, lockfile::Json, manifest_override, platform_install, repository, update,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    FullText,
    Name,
    Vendor,
}

#[derive(Clone)]
pub(super) struct Query {
    pub(super) text: String,
    pub(super) mode: Mode,
    pub(super) kind: Option<String>,
    pub(super) pattern: Regex,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut kind = None;
    let mut format = "text".to_owned();
    let (mut only_name, mut only_vendor, mut no_cache) = (false, false, false);
    let mut terms = Vec::new();
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer search arguments must be UTF-8")?;
        match arg.as_str() {
            "--" => {
                for arg in args {
                    terms.push(
                        arg.into_string()
                            .map_err(|_| "search terms must be UTF-8")?,
                    );
                }
                break;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: php-rs composer search [--only-name | --only-vendor] [--type TYPE] [--format text|json] <terms>..."
                );
                return Ok(ExitCode::SUCCESS);
            }
            "-N" | "--only-name" => only_name = true,
            "-O" | "--only-vendor" => only_vendor = true,
            "-f" | "--format" => format = next_text(&mut args, "format")?,
            "-t" | "--type" => kind = Some(next_text(&mut args, "type")?),
            "-d" | "--working-dir" => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            "--no-cache" => no_cache = true,
            "--no-ansi" | "--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" => {}
            arg if arg.starts_with("--format=") => format = arg["--format=".len()..].into(),
            arg if arg.starts_with("--type=") => kind = Some(arg["--type=".len()..].into()),
            arg if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into()
            }
            arg if arg.starts_with('-') => {
                return Err(format!("unsupported search option: {arg}").into());
            }
            _ => terms.push(arg),
        }
    }
    if !matches!(format.as_str(), "json" | "text") {
        eprintln!("Unsupported format \"{format}\". See help for supported formats.");
        return Ok(ExitCode::FAILURE);
    }
    let mode = match (only_name, only_vendor) {
        (true, true) => return Err("--only-name and --only-vendor cannot be used together".into()),
        (true, false) => Mode::Name,
        (false, true) => Mode::Vendor,
        (false, false) => Mode::FullText,
    };
    if terms.is_empty() {
        return Err("specify at least one search term".into());
    }
    let query = terms.join(" ");
    let pattern = query
        .split_whitespace()
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join("|");
    let query = Query {
        text: query,
        mode,
        kind,
        pattern: RegexBuilder::new(&pattern).case_insensitive(true).build()?,
    };
    let root = directory.canonicalize()?;
    let file = root.join(manifest_override().unwrap_or_else(|| "composer.json".into()));
    let source = update::read_optional(&file)?.unwrap_or_else(|| b"{}".to_vec());
    let manifest = install::json_from_bytes(&file, &source)?;
    let vendor = root.join(install::configured_vendor_directory(&manifest));
    let inventory: Value = update::read_optional(&vendor.join("composer/installed.json"))?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?
        .unwrap_or_default();
    let installed = inventory
        .as_array()
        .or_else(|| inventory["packages"].as_array());
    let installed = installed.into_iter().flatten().filter(|package| {
        package["type"] == "metapackage"
            || package["name"].as_str().is_some_and(|name| {
                install::valid_package_name(name) && vendor.join(name.to_ascii_lowercase()).exists()
            })
    });
    let mut results = packages(installed, &query);
    results.extend(packages(
        &platform_install::show_packages(&Value::Null)?,
        &query,
    ));
    results.extend(repository::search(
        &root, &source, &manifest, &query, no_cache,
    )?);

    let mut out = BufWriter::new(io::stdout().lock());
    if format == "json" {
        out.write_all(&Json::List(results).to_pretty_bytes()?)?;
    } else {
        print_text(&mut out, &results)?;
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn next_text(args: &mut impl Iterator<Item = OsString>, name: &str) -> Result<String> {
    args.next()
        .ok_or_else(|| format!("missing search {name}"))?
        .into_string()
        .map_err(|_| format!("search {name} must be UTF-8").into())
}

pub(super) fn packages<'a>(
    packages: impl IntoIterator<Item = &'a Value>,
    query: &Query,
) -> Vec<Json> {
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for package in packages {
        let Some(pretty) = package["name"].as_str() else {
            continue;
        };
        let name = pretty.to_ascii_lowercase();
        let name = if query.mode == Mode::Vendor {
            vendor(&name)
        } else {
            &name
        };
        if seen.contains(name)
            || query
                .kind
                .as_ref()
                .is_some_and(|kind| package["type"].as_str().unwrap_or("library") != kind)
        {
            continue;
        }
        let description = package["description"].as_str();
        if !query.pattern.is_match(name)
            && !(query.mode == Mode::FullText
                && (description.is_some_and(|text| query.pattern.is_match(text))
                    || package["keywords"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .any(|text| query.pattern.is_match(text))))
        {
            continue;
        }
        seen.insert(name.to_owned());
        let result_name = if query.mode == Mode::Vendor {
            name
        } else {
            pretty
        };
        let description = (query.mode != Mode::Vendor)
            .then_some(description)
            .flatten();
        let Json::Object(mut result) = row(result_name, description) else {
            unreachable!()
        };
        if query.mode != Mode::Vendor {
            match &package["abandoned"] {
                Value::Bool(true) => {
                    result.insert("abandoned".into(), Json::Bool(true));
                }
                Value::String(replacement) => {
                    let value = if replacement.is_empty() || replacement == "0" {
                        Json::Bool(true)
                    } else {
                        Json::Text(replacement.clone())
                    };
                    result.insert("abandoned".into(), value);
                }
                _ => {}
            }
        }
        matches.push(Json::Object(result));
    }
    matches
}

pub(super) fn row(name: &str, description: Option<&str>) -> Json {
    Json::Object(IndexMap::from([
        ("name".into(), Json::Text(name.into())),
        (
            "description".into(),
            description.map_or(Json::Null, |text| Json::Text(text.into())),
        ),
    ]))
}

pub(super) fn vendor(name: &str) -> &str {
    name.split_once('/').map_or(name, |(vendor, _)| vendor)
}

pub(super) fn field<'a>(row: &'a Json, name: &str) -> Option<&'a str> {
    match row.get(name) {
        Some(Json::Text(value)) => Some(value),
        _ => None,
    }
}

pub(super) fn truthy(value: Option<&Json>) -> bool {
    match value {
        None | Some(Json::Null | Json::Bool(false) | Json::Integer(0)) => false,
        Some(Json::Text(value)) => !value.is_empty() && value != "0",
        Some(Json::List(value)) => !value.is_empty(),
        Some(Json::Object(value)) => !value.is_empty(),
        Some(Json::Float(value)) => *value != 0.0,
        _ => true,
    }
}

fn print_text(out: &mut impl Write, results: &[Json]) -> io::Result<()> {
    const WARNING: &str = "! Abandoned ! ";
    const WARNING_WIDTH: usize = "<warning>! Abandoned !</warning> ".len();
    let width = env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(80)
        .max(80);
    let column = results
        .iter()
        .filter_map(|result| field(result, "name"))
        .map(str::len)
        .max()
        .unwrap_or_default()
        + 1;
    for item in results {
        let name = field(item, "name").unwrap_or_default();
        let description = field(item, "description").unwrap_or_default();
        let abandoned = truthy(item.get("abandoned"));
        write!(
            out,
            "{name}{}",
            " ".repeat(column.saturating_sub(name.len()))
        )?;
        if abandoned {
            write!(out, "{WARNING}")?;
        }
        let remaining =
            width.saturating_sub(column + 2 + if abandoned { WARNING_WIDTH } else { 0 });
        if description.len() > remaining {
            let end = description.floor_char_boundary(remaining.saturating_sub(3));
            writeln!(out, "{}...", &description[..end])?;
        } else {
            writeln!(out, "{description}")?;
        }
    }
    Ok(())
}
