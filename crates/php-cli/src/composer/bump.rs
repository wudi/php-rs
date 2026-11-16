use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, FileTimes};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::{Regex, RegexSet};
use serde_json::{Value, value::RawValue};

use super::{
    Result,
    constraint::Constraint,
    install,
    lockfile::{self, Json},
    update, version,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    All,
    Dev,
    Production,
    Neither,
}

impl Scope {
    pub(super) fn from_mode(mode: Option<&str>) -> Self {
        match mode {
            Some("dev") => Self::Dev,
            Some("no-dev") => Self::Production,
            _ => Self::All,
        }
    }
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let (mut dev_only, mut no_dev_only, mut dry_run, mut positional) = (false, false, false, false);
    let mut patterns = Vec::new();
    while let Some(arg) = args.next() {
        let text = arg.to_str().ok_or("Composer bump argument must be UTF-8")?;
        if !positional {
            match text {
                "--" => positional = true,
                "-h" | "--help" => {
                    println!(
                        "Usage: php-rs composer bump [--dev-only | --no-dev-only] [--dry-run] [packages...]"
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                "-D" | "--dev-only" => dev_only = true,
                "-R" | "--no-dev-only" => no_dev_only = true,
                "--dry-run" => dry_run = true,
                "--no-ansi" | "--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" => {}
                "-d" | "--working-dir" => {
                    directory = args.next().ok_or("missing working directory")?.into();
                }
                text if text.starts_with("--working-dir=") => {
                    directory = text["--working-dir=".len()..].into();
                }
                text if text.starts_with('-') => {
                    return Err(format!("unsupported bump option: {text}").into());
                }
                _ => patterns.push(text.to_owned()),
            }
        } else {
            patterns.push(text.to_owned());
        }
    }
    let directory = directory.canonicalize()?;
    let filename = env::var("COMPOSER")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .map_or_else(
            || "./composer.json".to_owned(),
            |name| name.trim().to_owned(),
        );
    let scope = match (dev_only, no_dev_only) {
        (true, true) => Scope::Neither,
        (true, false) => Scope::Dev,
        (false, true) => Scope::Production,
        (false, false) => Scope::All,
    };
    run_in(
        &directory,
        &filename,
        scope,
        dry_run,
        &patterns,
        "--dev-only",
        None,
    )
}

pub(super) fn after_update(
    directory: &Path,
    previous: Option<&Value>,
    resolved: &Value,
    scope: Scope,
    dry_run: bool,
) -> Result<ExitCode> {
    let old: BTreeMap<_, _> = previous
        .into_iter()
        .flat_map(locked_packages)
        .filter_map(|package| Some((package["name"].as_str()?, package)))
        .collect();
    let changed = locked_packages(resolved)
        .filter_map(|package| {
            let name = package["name"].as_str()?;
            if let Some(previous) = old.get(name)
                && same_lock_package(previous, package)
            {
                return None;
            }
            Some(name.to_owned())
        })
        .collect::<Vec<_>>();
    if changed.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!("Bumping dependencies");
    run_in(
        directory,
        "./composer.json",
        scope,
        dry_run,
        &changed,
        "--bump-after-update=dev",
        Some(resolved),
    )
}

fn locked_packages(lock: &Value) -> impl Iterator<Item = &Value> {
    ["packages", "packages-dev"]
        .into_iter()
        .flat_map(|section| lock[section].as_array().into_iter().flatten())
}

fn same_lock_package(old: &Value, new: &Value) -> bool {
    let normalized = |package: &Value| package["version"].as_str().and_then(version::normalize);
    let abandoned = |value: &Value| value == true || value.is_string();
    (old["version"] == new["version"] || normalized(old) == normalized(new))
        && old["source"]["reference"] == new["source"]["reference"]
        && old["dist"]["reference"] == new["dist"]["reference"]
        && abandoned(&old["abandoned"]) == abandoned(&new["abandoned"])
        && old["abandoned"].as_str() == new["abandoned"].as_str()
}

fn run_in(
    directory: &Path,
    filename: &str,
    scope: Scope,
    dry_run: bool,
    patterns: &[String],
    hint: &str,
    resolved: Option<&Value>,
) -> Result<ExitCode> {
    let path = directory.join(filename);
    let lock_path = if path
        .extension()
        .is_some_and(|extension| extension == "json")
    {
        path.with_extension("lock")
    } else {
        let mut lock_name = path.as_os_str().to_owned();
        lock_name.push(".lock");
        PathBuf::from(lock_name)
    };
    let source = fs::read(&path).map_err(|error| format!("{filename} is not readable: {error}"))?;
    let root = install::json_from_bytes(&path, &source)?;
    let lock_disabled = root["config"]["lock"] == false;
    let virtual_lock = resolved.filter(|_| dry_run || lock_disabled);
    if lock_disabled && virtual_lock.is_none() {
        return Err("No lockfile found. Unable to read locked packages".into());
    }
    let lock_source = update::read_optional(&lock_path)?;
    let disk_lock = if virtual_lock.is_none() {
        lock_source
            .as_deref()
            .map(|source| install::json_from_bytes(&lock_path, source))
            .transpose()?
            .filter(|lock| lock["packages"].is_array())
    } else {
        None
    };
    let lock = virtual_lock.or(disk_lock.as_ref());
    if let Some(lock) = lock
        && !lock_disabled
        && !lockfile::is_fresh(&source, lock)?
    {
        eprintln!(
            "The lock file is not up to date with the latest changes in composer.json. Run the appropriate `update` to fix that before you use the `bump` command."
        );
        return Ok(ExitCode::from(2));
    }
    let installed;
    let entries: Vec<_> = if let Some(lock) = lock {
        locked_packages(lock).collect()
    } else {
        let installed_path = directory
            .join(install::configured_vendor_directory(&root))
            .join("composer/installed.json");
        installed = update::read_optional(&installed_path)?
            .map(|bytes| serde_json::from_slice::<Value>(&bytes))
            .transpose()?
            .unwrap_or(Value::Null);
        installed
            .as_array()
            .or_else(|| installed["packages"].as_array())
            .into_iter()
            .flatten()
            .collect()
    };
    if matches!(scope, Scope::All | Scope::Production) && root["type"] != "project" {
        eprintln!(
            "Warning: Bumping dependency constraints is not recommended for libraries as it will narrow down your dependencies and may cause problems for your users."
        );
        if root["type"].is_null() {
            eprintln!(
                "If your package is not a library, you can explicitly specify the \"type\" by using \"composer config type project\"."
            );
        }
        eprintln!(
            "Alternatively you can use {hint} to only bump dependencies within \"require-dev\"."
        );
    }
    let packages: BTreeMap<_, _> = entries
        .iter()
        .filter_map(|entry| Some((entry["name"].as_str()?.to_ascii_lowercase(), *entry)))
        .collect();
    let filters = RegexSet::new(patterns.iter().map(|pattern| {
        let name = pattern.split([':', '=', ' ']).next().unwrap_or_default();
        format!("(?i)^{}$", regex::escape(name).replace(r"\*", ".*"))
    }))?;
    let Json::Object(manifest) = serde_json::from_slice(&source)? else {
        return Err("composer.json must be a JSON object".into());
    };
    let mut updates = Vec::new();
    for (section, skip) in [
        ("require", matches!(scope, Scope::Dev | Scope::Neither)),
        (
            "require-dev",
            matches!(scope, Scope::Production | Scope::Neither),
        ),
    ] {
        if skip {
            continue;
        }
        let Some(Json::Object(links)) = manifest.get(section) else {
            continue;
        };
        for (name, constraint) in links {
            let lower = name.to_ascii_lowercase();
            if lockfile::is_platform(&lower) || (!patterns.is_empty() && !filters.is_match(&lower))
            {
                continue;
            }
            if let Json::Text(constraint) = constraint
                && let Some(package) = packages.get(&lower)
                && let Some(bumped) = bump_requirement(constraint, package)
            {
                updates.push((section, name.as_str(), bumped));
            }
        }
    }
    if updates.is_empty() {
        println!("No requirements to update in {filename}.");
        return Ok(ExitCode::SUCCESS);
    }
    if dry_run {
        println!("{filename} would be updated with:");
        for (section, name, version) in updates {
            println!(" - {section}.{}: {version}", name.to_ascii_lowercase());
        }
        return Ok(ExitCode::FAILURE);
    }
    let modified = edit_manifest(&source, &updates)?;
    let lock_update = if disk_lock.is_some() {
        let original = lock_source.as_deref().expect("lock was parsed from disk");
        Some(edit_lock(original, &lockfile::content_hash(&modified)?)?)
    } else {
        None
    };
    let project_lock = File::open(directory)?;
    project_lock.lock()?;
    if fs::read(&path)? != source || update::read_optional(&lock_path)? != lock_source {
        return Err("Composer files changed while calculating dependency bumps".into());
    }
    update::write_file(&path, &modified)?;
    if let Some(lock_update) = lock_update {
        let timestamp = fs::metadata(&lock_path)
            .and_then(|metadata| metadata.modified())
            .ok();
        if let Err(error) = update::write_file(&lock_path, &lock_update) {
            update::write_file(&path, &source)?;
            return Err(error.into());
        }
        if let Some(timestamp) = timestamp
            && let Ok(file) = File::open(&lock_path)
        {
            let _ = file.set_times(FileTimes::new().set_modified(timestamp));
        }
    }
    println!("{filename} has been updated ({} changes).", updates.len());
    Ok(ExitCode::SUCCESS)
}

fn bump_requirement(text: &str, package: &Value) -> Option<String> {
    static TRAILING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:\.(?:0|9999999))+(-dev)?$").expect("version suffix"));
    static NUMERIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9]+(?:\.[0-9]+)*$").expect("numeric version"));
    if text.starts_with("dev-") {
        return None;
    }
    let original = Constraint::parse(text)?;
    if original.has_explicit_branches() {
        return None;
    }
    let pretty = package["version"].as_str()?;
    let mut installed = package["version_normalized"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| version::normalize(pretty))?;
    if installed.starts_with("dev-") {
        let aliases = package["extra"]["branch-alias"].as_object()?;
        let alias = aliases
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(pretty))?
            .1
            .as_str()?;
        if !alias.ends_with("-dev") || alias == "9999999-dev" {
            return None;
        }
        installed = version::normalize(alias)?;
    }
    let version = TRAILING.replace(&installed, "");
    if !NUMERIC.is_match(&version) {
        return None;
    }
    let major_width = if installed.starts_with("0.") {
        installed.match_indices('.').nth(1)?.0
    } else {
        installed.find('.')?
    };
    let major = &installed[..major_width];
    let exact = Constraint::exact(installed.clone());
    let mut result = text.to_owned();
    for (range, term) in constraint_terms(text).into_iter().rev() {
        let Some(replacement) = bump_term(term, &version, major, || {
            let left = text[..range.start].rfind('|').map_or(0, |i| i + 1);
            let right = text[range.end..]
                .find('|')
                .map_or(text.len(), |i| range.end + i);
            Constraint::parse(text[left..right].trim()).is_some_and(|part| part.intersects(&exact))
        }) else {
            continue;
        };
        result.replace_range(range, &replacement);
    }
    if result == text || original.equivalent_ranges(&Constraint::parse(&result)?) {
        return None;
    }
    Some(result)
}

fn constraint_terms(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut tokens = Vec::new();
    let mut start = 0;
    for (end, byte) in text.bytes().enumerate().chain([(text.len(), b' ')]) {
        if matches!(byte, b' ' | b'|' | b',') {
            if start < end {
                let token = &text[start..end];
                let len = token.find('@').unwrap_or(token.len());
                tokens.push((start..start + len, &token[..len]));
            }
            start = end + 1;
        }
    }
    tokens
}

fn bump_term(
    term: &str,
    version: &str,
    major: &str,
    in_range: impl FnOnce() -> bool,
) -> Option<String> {
    static NUMERIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^v?[0-9]+(?:\.[0-9]+)*$").expect("numeric constraint"));
    let dots = |value: &str| value.bytes().filter(|byte| *byte == b'.').count();
    let suffix = if dots(term) == 2 && dots(version) == 1 {
        ".0"
    } else {
        ""
    };
    if term == "*" {
        return Some(format!(">={version}"));
    }
    if let Some(lower) = term.strip_prefix(">=") {
        return (NUMERIC.is_match(lower) && in_range()).then(|| format!(">={version}{suffix}"));
    }
    let numeric = term
        .trim_start_matches(['^', '~'])
        .strip_prefix('v')
        .unwrap_or_else(|| term.trim_start_matches(['^', '~']));
    if let Some(rest) = numeric.strip_prefix(major) {
        if term.starts_with('^')
            && NUMERIC.is_match(numeric)
            && (rest.is_empty() || rest.starts_with('.'))
        {
            return Some(format!("^{version}{suffix}"));
        }
        if term.starts_with('~')
            && NUMERIC.is_match(numeric)
            && rest.starts_with('.')
            && (1..=3).contains(&dots(rest))
        {
            if dots(term) == 1 {
                return Some(format!("^{version}{suffix}"));
            }
            let mut parts = version.split('.').chain(std::iter::repeat("0"));
            let version = parts
                .by_ref()
                .take(dots(term) + 1)
                .collect::<Vec<_>>()
                .join(".");
            return Some(format!("~{version}"));
        }
        if !term.starts_with(['^', '~'])
            && rest.starts_with('.')
            && rest[1..].split('.').all(|part| matches!(part, "*" | "x"))
        {
            return Some(format!("^{version}{suffix}"));
        }
    }
    None
}

fn edit_manifest(source: &[u8], updates: &[(&str, &str, String)]) -> Result<Vec<u8>> {
    let root: BTreeMap<String, &RawValue> = serde_json::from_slice(source)?;
    let mut edits = Vec::new();
    for section in ["require", "require-dev"] {
        if let Some(raw) = root.get(section) {
            let links: BTreeMap<String, &RawValue> = serde_json::from_str(raw.get())?;
            for (_, name, version) in updates.iter().filter(|(key, _, _)| *key == section) {
                if let Some(value) = links.get(*name) {
                    let start = value.get().as_ptr() as usize - source.as_ptr() as usize;
                    edits.push((
                        start..start + value.get().len(),
                        serde_json::to_vec(version)?,
                    ));
                }
            }
        }
    }
    let mut modified = Vec::with_capacity(source.len());
    let mut end = 0;
    edits.sort_by_key(|(range, _)| range.start);
    for (range, value) in edits {
        modified.extend_from_slice(&source[end..range.start]);
        modified.extend(value);
        end = range.end;
    }
    modified.extend_from_slice(&source[end..]);
    Ok(modified)
}

fn edit_lock(source: &[u8], hash: &str) -> Result<Vec<u8>> {
    let root: BTreeMap<String, &RawValue> = serde_json::from_slice(source)?;
    if let Some(raw) = root.get("content-hash") {
        let start = raw.get().as_ptr() as usize - source.as_ptr() as usize;
        let mut modified = source.to_vec();
        modified.splice(start..start + raw.get().len(), serde_json::to_vec(hash)?);
        return Ok(modified);
    }
    let Json::Object(mut root) = serde_json::from_slice(source)? else {
        return Err("composer.lock must be a JSON object".into());
    };
    root.insert("content-hash".into(), Json::Text(hash.to_owned()));
    Json::Object(root).to_pretty_bytes()
}
