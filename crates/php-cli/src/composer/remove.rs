use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::process::ExitCode;

use serde_json::Value;

use super::{
    Result, install,
    lockfile::{Json, is_platform},
    update::{self, Dependencies, Mutation, MutationOptions, package_pattern},
};

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut options = MutationOptions::default();
    let mut install_args = Vec::new();
    let mut packages = Vec::new();
    let (mut dev, mut no_update, mut unused, mut listed_only, mut all) =
        (false, false, false, false, false);
    let mut no_audit = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer remove [package ...] [--unused] [--dev] [--no-update | --no-install] [--dry-run]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("--dev") => dev = true,
            Some("--no-update") => no_update = true,
            Some("--no-install") => options.no_install = true,
            Some("--unused") => unused = true,
            Some("--no-blocking" | "--no-security-blocking") => options.no_blocking = true,
            Some("--no-audit") => no_audit = true,
            Some("-w" | "--update-with-dependencies") => {}
            Some("-W" | "--with-all-dependencies" | "--update-with-all-dependencies") => all = true,
            Some("--no-update-with-dependencies") => listed_only = true,
            Some("--update-no-dev") => install_args.push("--no-dev".into()),
            Some(
                "--working-dir"
                | "-d"
                | "--ignore-platform-req"
                | "--audit-format"
                | "--apcu-autoloader-prefix",
            ) => {
                install_args.push(arg);
                install_args.push(args.next().ok_or("missing remove option value")?);
            }
            Some(value) if value.starts_with('-') => install_args.push(arg),
            Some(value)
                if value == "*"
                    || is_platform(value)
                    || install::valid_package_name(&value.replace('*', "x")) =>
            {
                packages.push(value.to_ascii_lowercase());
            }
            Some(value) => return Err(format!("invalid package to remove: {value}").into()),
            None => return Err("remove arguments must be UTF-8".into()),
        }
    }
    if packages.is_empty() && !unused {
        return Err("specify at least one package to remove or use --unused".into());
    }
    options.dependencies = if all {
        Dependencies::All
    } else if listed_only {
        Dependencies::Listed
    } else {
        Dependencies::Transitive
    };
    let Some(mut install_options) = install::parse_options(install_args.into_iter())? else {
        return Ok(ExitCode::SUCCESS);
    };
    install_options.audit.for_update(no_audit)?;
    let root = install_options.directory.canonicalize()?;
    let path = install_options.project_manifest(&root);
    let source = fs::read(&path)?;
    let manifest = install::json_from_bytes(&path, &source)?;
    install_options.enable_config(&manifest)?;
    if unused {
        let lock_path = super::lockfile::path_for_manifest(&path);
        if manifest["config"]["lock"] == false || !lock_path.try_exists()? {
            return Err(
                "A valid composer.lock file is required to run this command with --unused".into(),
            );
        }
        packages.extend(unused_packages(
            &manifest,
            &install::read_json(&lock_path)?,
        )?);
        if packages.is_empty() {
            eprintln!("No unused packages to remove");
            return Ok(ExitCode::SUCCESS);
        }
    }
    let (section, opposite) = if dev {
        ("require-dev", "require")
    } else {
        ("require", "require-dev")
    };
    let dry_run = install_options.dry_run;
    let modified = remove_requirements(
        &source,
        &packages,
        section,
        opposite,
        !no_update && !dry_run,
    )?;
    let result = update::run_mutation(
        &root,
        Some(&source),
        &modified,
        install_options,
        Mutation {
            options,
            no_update,
            packages: packages.clone(),
            require: None,
        },
    )?;
    if result == ExitCode::SUCCESS && !no_update && !dry_run {
        let inventory = root
            .join(install::vendor_directory(&manifest)?)
            .join("composer/installed.json");
        if inventory.is_file() {
            let installed = install::read_json(&inventory)?;
            if let Some(package) = packages.iter().find(|name| {
                installed["packages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|entry| entry["name"].as_str() == Some(name.as_str()))
            }) {
                eprintln!(
                    "Removal failed, {package} is still present, it may be required by another package."
                );
                return Ok(ExitCode::from(2));
            }
        }
    }
    Ok(result)
}

fn remove_requirements(
    source: &[u8],
    packages: &[String],
    section: &str,
    opposite: &str,
    remove_plugin_permissions: bool,
) -> Result<Vec<u8>> {
    let Json::Object(mut manifest) = serde_json::from_slice(source)? else {
        return Err("composer.json must be a JSON object".into());
    };
    let mut changed = false;
    for package in packages {
        let pattern = package_pattern(package)?;
        let mut removed = false;
        if let Some(Json::Object(links)) = manifest.get_mut(section) {
            let count = links.len();
            links.retain(|name, _| !pattern.is_match(&name.to_ascii_lowercase()));
            removed = links.len() != count;
            if removed && links.is_empty() {
                manifest.shift_remove(section);
            }
        }
        if removed {
            changed = true;
        } else if let Some(Json::Object(links)) = manifest.get(opposite)
            && links
                .keys()
                .any(|name| pattern.is_match(&name.to_ascii_lowercase()))
        {
            eprintln!("{package} could not be found in {section} but it is present in {opposite}");
        } else {
            eprintln!("{package} is not required in your composer.json and has not been removed");
        }
    }
    if remove_plugin_permissions
        && let Some(Json::Object(config)) = manifest.get_mut("config")
        && let Some(Json::Object(permissions)) = config.get_mut("allow-plugins")
    {
        let count = permissions.len();
        permissions.retain(|name, _| !packages.contains(name));
        if permissions.len() != count {
            changed = true;
            if permissions.is_empty() {
                config.shift_remove("allow-plugins");
            }
        }
    }
    if changed {
        Json::Object(manifest).to_pretty_bytes()
    } else {
        Ok(source.to_vec())
    }
}

fn unused_packages(manifest: &Value, lock: &Value) -> Result<Vec<String>> {
    let packages = lock["packages"]
        .as_array()
        .ok_or("invalid composer.lock packages")?;
    let mut by_name = HashMap::<String, Vec<usize>>::new();
    for (index, package) in packages.iter().enumerate() {
        let name = package["name"]
            .as_str()
            .ok_or("locked package has no name")?;
        let provided = ["provide", "replace"]
            .into_iter()
            .flat_map(|key| {
                package[key]
                    .as_object()
                    .into_iter()
                    .flat_map(|links| links.keys())
            })
            .map(String::as_str);
        for name in std::iter::once(name).chain(provided) {
            by_name
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(index);
        }
    }
    let mut pending: Vec<_> = ["require", "require-dev"]
        .into_iter()
        .flat_map(|key| {
            manifest[key]
                .as_object()
                .into_iter()
                .flat_map(|links| links.keys())
        })
        .collect();
    let mut used = HashSet::new();
    while let Some(name) = pending.pop() {
        if let Some(indices) = by_name.remove(&name.to_ascii_lowercase()) {
            for index in indices {
                if used.insert(index) {
                    pending.extend(
                        packages[index]["require"]
                            .as_object()
                            .into_iter()
                            .flat_map(|links| links.keys()),
                    );
                }
            }
        }
    }
    Ok(packages
        .iter()
        .enumerate()
        .filter(|(index, _)| !used.contains(index))
        .filter_map(|(_, package)| package["name"].as_str().map(str::to_ascii_lowercase))
        .collect())
}
