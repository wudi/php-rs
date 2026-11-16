use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::process::ExitCode;

use serde_json::{Value, json};

use super::{Result, install, update, version};

pub(super) struct Selection {
    pub(super) original: Value,
    pub(super) names: HashSet<String>,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut install_args = Vec::new();
    let mut patterns = Vec::new();
    let mut kinds = HashSet::new();
    let mut positional = false;
    while let Some(arg) = args.next() {
        let text = arg
            .to_str()
            .ok_or("Composer reinstall argument must be UTF-8")?;
        if positional {
            patterns.push(text.to_owned());
            continue;
        }
        match text {
            "--" => positional = true,
            "-h" | "--help" => {
                println!(
                    "Usage: php-rs composer reinstall [--type=type | package ...] [--prefer-install=dist|source|auto] [--no-autoloader]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "--type" => {
                let kind = args.next().ok_or("missing package type")?;
                kinds.insert(
                    kind.into_string()
                        .map_err(|_| "package type must be UTF-8")?,
                );
            }
            text if text.starts_with("--type=") => {
                kinds.insert(text["--type=".len()..].to_owned());
            }
            "-d"
            | "--working-dir"
            | "--prefer-install"
            | "--apcu-autoloader-prefix"
            | "--ignore-platform-req" => {
                install_args.push(arg);
                install_args.push(args.next().ok_or("missing reinstall option value")?);
            }
            "--no-dev" | "--dev" | "--download-only" | "--dry-run" => {
                return Err(format!("unsupported reinstall option: {text}").into());
            }
            text if text.starts_with('-') => install_args.push(arg),
            _ => patterns.push(text.to_owned()),
        }
    }
    if !patterns.is_empty() && !kinds.is_empty() {
        return Err("You cannot specify package names and filter by type at the same time.".into());
    }
    if patterns.is_empty() && kinds.is_empty() {
        return Err("You must pass one or more package names to be reinstalled.".into());
    }
    let Some(mut options) = install::parse_options(install_args.into_iter())? else {
        return Ok(ExitCode::SUCCESS);
    };
    let root = options.directory.canonicalize()?;
    let path = options.project_manifest(&root);
    let source = fs::read(&path)?;
    let manifest = install::json_from_bytes(&path, &source)?;
    options.enable_config(&manifest)?;
    let vendor = root.join(install::vendor_directory(&manifest)?);
    let original = update::read_optional(&vendor.join("composer/installed.json"))?
        .map(|bytes| serde_json::from_slice::<Value>(&bytes))
        .transpose()?
        .unwrap_or_else(|| json!({"packages": []}));
    let installed = original["packages"]
        .as_array()
        .ok_or("invalid installed package inventory")?;
    let mut names = HashSet::new();
    for pattern in &patterns {
        let matcher = update::package_pattern(&pattern.to_ascii_lowercase())?;
        let mut matched = false;
        for package in installed {
            if let Some(name) = package["name"].as_str().map(str::to_ascii_lowercase)
                && matcher.is_match(&name)
            {
                matched = true;
                names.insert(name);
            }
        }
        if !matched {
            eprintln!(r#"Pattern "{pattern}" does not match any currently installed packages."#);
        }
    }
    for package in installed {
        if kinds.contains(package["type"].as_str().unwrap_or("library"))
            && let Some(name) = package["name"].as_str()
        {
            names.insert(name.to_ascii_lowercase());
        }
    }
    if names.is_empty() {
        eprintln!("Found no packages to reinstall, aborting.");
        return Ok(ExitCode::FAILURE);
    }
    let dev_names: HashSet<_> = original["dev-package-names"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let (developers, production): (Vec<_>, Vec<_>) = installed.iter().partition(|package| {
        package["name"]
            .as_str()
            .is_some_and(|name| dev_names.contains(name))
    });
    let lock_path = super::lockfile::path_for_manifest(&path);
    let aliases = if manifest["config"]["lock"] != false
        && let Ok(lock) = install::read_json(&lock_path)
    {
        lock["aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|alias| {
                let original = alias["version"].as_str().and_then(version::normalize);
                installed.iter().any(|package| {
                    package["name"] == alias["package"]
                        && original.is_some()
                        && original == package["version"].as_str().and_then(version::normalize)
                })
            })
            .cloned()
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let lock = json!({"packages": production, "packages-dev": developers, "aliases": aliases});
    options.no_dev = original["dev"] == false;
    options.validated_lock = true;
    options.reinstall = Some(Selection { original, names });
    let mut scripts = install::scripts(&root, &manifest, &options)?;
    scripts.activate_installed_plugins(&source, options.no_plugins)?;
    let status = scripts.dispatch("pre-install-cmd")?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    install::install_locked(
        &root,
        &source,
        &manifest,
        &lock,
        options,
        &mut scripts,
        "post-install-cmd",
        None,
    )
}
