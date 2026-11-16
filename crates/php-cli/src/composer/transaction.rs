use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::{
    Result,
    cache::clone_snapshot,
    git_source,
    install::{Package, valid_package_name},
    lockfile, metadata, version,
};

pub(super) struct Plan<'a> {
    pub(super) downloads: Vec<&'a Package>,
    previous: Vec<&'a Value>,
    installs: usize,
    updates: usize,
    removals: usize,
    changes: Vec<Option<Change<'a>>>,
}

enum Change<'a> {
    Install,
    Update(&'a Value),
}

impl<'a> Plan<'a> {
    pub(super) fn build(
        vendor: &Path,
        previous: Option<&'a Value>,
        packages: &'a [Package],
        dry_run: bool,
        reinstall: Option<&HashSet<String>>,
    ) -> Result<Self> {
        let mut old = BTreeMap::new();
        if let Some(previous) = previous {
            let entries = previous["packages"]
                .as_array()
                .ok_or("invalid installed package inventory")?;
            for entry in entries {
                let name = entry["name"]
                    .as_str()
                    .ok_or("installed package has no name")?;
                if !valid_package_name(name) {
                    return Err(format!("invalid installed package name: {name}").into());
                }
                let name = name.to_ascii_lowercase();
                let valid_path = if entry["type"].as_str() == Some("metapackage") {
                    entry.get("install-path") == Some(&Value::Null)
                } else {
                    entry["install-path"].as_str() == Some(&metadata::install_path(&name))
                };
                if !dry_run && !valid_path {
                    return Err(format!(
                        "{name}: existing package uses an unsupported install path"
                    )
                    .into());
                }
                if old.insert(name, entry).is_some() {
                    return Err("duplicate package in installed inventory".into());
                }
            }
        }

        let mut plan = Self {
            downloads: Vec::new(),
            previous: Vec::new(),
            installs: 0,
            updates: 0,
            removals: 0,
            changes: if dry_run {
                Vec::with_capacity(packages.len())
            } else {
                Vec::new()
            },
        };
        for package in packages {
            let needs_files = !package.is_metapackage();
            let forced = reinstall.is_some_and(|selected| selected.contains(&package.name));
            let change = match old.remove(&package.name) {
                Some(_) if reinstall.is_some() && !forced => None,
                Some(entry)
                    if (!needs_files || vendor.join(&package.name).is_dir())
                        && same_package(entry, package)
                        && !forced =>
                {
                    None
                }
                Some(entry) => {
                    plan.updates += 1;
                    plan.previous.push(entry);
                    if needs_files {
                        plan.downloads.push(package);
                    }
                    Some(Change::Update(entry))
                }
                None => {
                    plan.installs += 1;
                    if needs_files {
                        plan.downloads.push(package);
                    }
                    Some(Change::Install)
                }
            };
            if dry_run {
                plan.changes.push(change);
            }
        }
        plan.removals = old.len();
        plan.previous.extend(old.into_values());
        if dry_run {
            return Ok(plan);
        }
        for entry in &plan.previous {
            if entry["installation-source"].as_str() == Some("source") {
                let name = entry["name"]
                    .as_str()
                    .expect("validated name")
                    .to_ascii_lowercase();
                check_parents(vendor, Path::new(&name))?;
                let reference = entry["source"]["reference"]
                    .as_str()
                    .ok_or("installed source has no reference")?;
                git_source::check_clean(&vendor.join(&name), reference)
                    .map_err(|error| format!("{name}: {error}"))?;
            }
        }
        Ok(plan)
    }

    pub(super) fn report(&self) {
        if self.installs + self.updates + self.removals == 0 {
            eprintln!("Nothing to install, update or remove");
        } else {
            eprintln!(
                "Package operations: {} install{}, {} update{}, {} removal{}",
                self.installs,
                plural(self.installs),
                self.updates,
                plural(self.updates),
                self.removals,
                plural(self.removals)
            );
        }
    }

    pub(super) fn report_reinstall(&self) {
        for entry in self.previous.iter().rev() {
            let name = entry["name"].as_str().expect("validated installed name");
            let pretty = entry["version"].as_str().unwrap_or_default();
            let dev = version::normalize(pretty).is_some_and(|value| version::is_dev(&value));
            let full = full_version(pretty, dev, |key| entry.get(key));
            eprintln!("  - Removing {name} ({full})");
        }
    }

    pub(super) fn report_operations(&self, packages: &[Package], verbose: bool) {
        if self.installs + self.updates + self.removals == 0 {
            return;
        }
        let removals: Vec<_> = self.previous[self.previous.len() - self.removals..]
            .iter()
            .rev()
            .filter_map(|entry| entry["name"].as_str().map(|name| (name, entry)))
            .collect();
        let mut installs = Vec::new();
        let mut updates = Vec::new();
        let mut lines = Vec::new();

        let mut order = operation_order(packages);
        order.retain(|&index| self.changes[index].is_some());
        for index in prioritize_plugins(packages, order) {
            let Some(change) = &self.changes[index] else {
                continue;
            };
            let package = &packages[index];
            let target = full_version(
                &package.version,
                version::is_dev(&package.normalized),
                |key| package.metadata.get(key),
            );
            let label = format!("{}:{target}", package.name);
            match change {
                Change::Install => {
                    installs.push(label);
                    lines.push(format!("Installing {} ({target})", package.name));
                }
                Change::Update(entry) => {
                    updates.push(label);
                    let old = entry["version"].as_str().unwrap_or_default();
                    let old_normalized = version::normalize(old).unwrap_or_else(|| old.into());
                    let mut from =
                        full_version(old, version::is_dev(&old_normalized), |key| entry.get(key));
                    let mut target = target;
                    if from == target {
                        for kind in ["source", "dist"] {
                            let old_ref = entry[kind]["reference"].as_str();
                            let new_ref = package
                                .metadata
                                .get(kind)
                                .and_then(|value| value["reference"].as_str());
                            if old_ref != new_ref {
                                from = display_reference(
                                    old,
                                    old_ref,
                                    entry["source"]["type"].as_str(),
                                );
                                target = display_reference(
                                    &package.version,
                                    new_ref,
                                    package
                                        .metadata
                                        .get("source")
                                        .and_then(|value| value["type"].as_str()),
                                );
                                break;
                            }
                        }
                    }
                    let action = if old_normalized.starts_with("dev-")
                        || package.normalized.starts_with("dev-")
                        || php_engine::builtins::funcs::version_cmp(
                            old_normalized.as_bytes(),
                            package.normalized.as_bytes(),
                        ) <= 0
                    {
                        "Upgrading"
                    } else {
                        "Downgrading"
                    };
                    lines.push(format!("{action} {} ({from} => {target})", package.name));
                }
            }
        }

        if verbose && !installs.is_empty() {
            eprintln!("Installs: {}", installs.join(", "));
        }
        if verbose && !updates.is_empty() {
            eprintln!("Updates: {}", updates.join(", "));
        }
        if verbose && !removals.is_empty() {
            eprintln!(
                "Removals: {}",
                removals
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        for (name, entry) in removals {
            let pretty = entry["version"].as_str().unwrap_or_default();
            let dev = version::normalize(pretty).is_some_and(|value| version::is_dev(&value));
            let full = full_version(pretty, dev, |key| entry.get(key));
            eprintln!("  - Removing {name} ({full})");
        }
        for line in lines {
            eprintln!("  - {line}");
        }
    }

    pub(super) fn prepare(&self, vendor: &Path, staging: &Path, bin_dir: &Path) -> Result<()> {
        if vendor.is_dir() {
            if !clone_snapshot(vendor, staging) {
                remove_entry(staging)?;
                let status = Command::new("/bin/cp")
                    .arg("-a")
                    .arg(vendor)
                    .arg(staging)
                    .status()?;
                if !status.success() {
                    return Err("could not stage existing vendor directory".into());
                }
            }
        } else {
            fs::create_dir(staging)?;
        }
        for package in &self.previous {
            if package["type"].as_str() == Some("metapackage") {
                continue;
            }
            let name = package["name"]
                .as_str()
                .expect("validated package name")
                .to_ascii_lowercase();
            let path = staging.join(&name);
            check_parents(staging, Path::new(&name))?;
            remove_entry(&path)?;
            remove_empty(path.parent().expect("package vendor directory"))?;
            if let Some(bins) = package["bin"].as_array() {
                for bin in bins.iter().filter_map(Value::as_str) {
                    if let Some(bin) = Path::new(bin).file_name() {
                        for filename in [bin.to_owned(), super::binary::batch_name(bin)] {
                            let relative = bin_dir.join(filename);
                            check_parents(staging, &relative)?;
                            let proxy = staging.join(relative);
                            // A directory may be an unrelated user-created entry.
                            if !fs::symlink_metadata(&proxy).is_ok_and(|info| info.is_dir()) {
                                remove_entry(&proxy)?;
                            }
                        }
                    }
                }
                remove_empty(&staging.join(bin_dir))?;
            }
        }
        for package in &self.downloads {
            check_parents(staging, Path::new(&package.name))?;
            if fs::symlink_metadata(staging.join(&package.name)).is_ok() {
                return Err(format!(
                    "{}: package destination is occupied by an unmanaged entry",
                    package.name
                )
                .into());
            }
        }
        for file in ["installed.json", "installed.php", "InstalledVersions.php"] {
            let path = Path::new("composer").join(file);
            check_parents(staging, &path)?;
            if fs::symlink_metadata(staging.join(&path))
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                return Err(
                    format!("refusing to overwrite a symlink at {}", path.display()).into(),
                );
            }
        }
        Ok(())
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn full_version<'a>(pretty: &str, dev: bool, get: impl Fn(&str) -> Option<&'a Value>) -> String {
    if !dev {
        return pretty.to_owned();
    }
    let source = get("source");
    let source_type = source.and_then(|value| value["type"].as_str());
    let reference = match source_type {
        Some("git" | "hg") => source
            .and_then(|value| value["reference"].as_str())
            .filter(|reference| !reference.is_empty())
            .or_else(|| get("dist").and_then(|value| value["reference"].as_str())),
        None => get("dist").and_then(|value| value["reference"].as_str()),
        _ => None,
    };
    display_reference(pretty, reference, source_type)
}

fn display_reference(pretty: &str, reference: Option<&str>, source_type: Option<&str>) -> String {
    match reference {
        Some(reference) if !reference.is_empty() => {
            let short = if reference.len() == 40 && source_type != Some("svn") {
                reference.get(..7).unwrap_or(reference)
            } else {
                reference
            };
            format!("{pretty} {short}")
        }
        _ => pretty.to_owned(),
    }
}

fn operation_order(packages: &[Package]) -> Vec<usize> {
    let mut providers = HashMap::<&str, Vec<usize>>::new();
    for (index, package) in packages.iter().enumerate().rev() {
        for name in package_names(package) {
            providers.entry(name).or_default().push(index);
        }
    }
    let dependencies: Vec<Vec<_>> = packages
        .iter()
        .map(|package| {
            names_in(package, "require")
                .filter_map(|name| providers.get(name))
                .flatten()
                .copied()
                .collect()
        })
        .collect();
    let mut roots = vec![true; packages.len()];
    for (index, requires) in dependencies.iter().enumerate().rev() {
        if roots[index] {
            for &required in requires {
                if required != index {
                    roots[required] = false;
                }
            }
        }
    }

    let mut order = Vec::with_capacity(packages.len());
    let mut seen = vec![false; packages.len()];
    let mut stack = Vec::new();
    for index in (0..packages.len()).filter(|&index| roots[index]) {
        stack.push((index, false));
        while let Some((index, visited)) = stack.pop() {
            if visited {
                order.push(index);
            } else if !seen[index] {
                seen[index] = true;
                stack.push((index, true));
                stack.extend(
                    dependencies[index]
                        .iter()
                        .map(|&dependency| (dependency, false)),
                );
            }
        }
    }
    order
}

fn names_in<'a>(package: &'a Package, field: &str) -> impl Iterator<Item = &'a str> {
    package
        .metadata
        .get(field)
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|entries| entries.keys().map(String::as_str))
}

fn package_names(package: &Package) -> impl Iterator<Item = &str> {
    std::iter::once(package.name.as_str())
        .chain(names_in(package, "provide"))
        .chain(names_in(package, "replace"))
}

fn prioritize_plugins(packages: &[Package], order: Vec<usize>) -> impl Iterator<Item = usize> {
    let mut download_requirements = HashSet::new();
    let mut plugin_requirements = HashSet::new();
    let mut download_plugins = Vec::new();
    let mut download_dependencies = Vec::new();
    let mut plugins = Vec::new();
    let mut plugin_dependencies = Vec::new();
    let mut regular = Vec::new();

    // Walk dependents first so a plugin's requirements propagate to the
    // earlier operations that install or update their providers.
    for index in order.into_iter().rev() {
        let package = &packages[index];
        let kind = package.metadata.get("type").and_then(Value::as_str);
        let modifies_downloads = kind == Some("composer-plugin")
            && package
                .metadata
                .get("extra")
                .and_then(|extra| extra["plugin-modifies-downloads"].as_bool())
                == Some(true);
        let plugin = matches!(kind, Some("composer-plugin" | "composer-installer"));
        let mut requirements = names_in(package, "require")
            .filter(|name| !lockfile::is_platform(name))
            .peekable();

        if modifies_downloads
            || package_names(package).any(|name| download_requirements.contains(name))
        {
            if modifies_downloads && requirements.peek().is_none() {
                download_plugins.push(index);
            } else {
                download_requirements.extend(requirements);
                download_dependencies.push(index);
            }
        } else if plugin || package_names(package).any(|name| plugin_requirements.contains(name)) {
            if plugin && requirements.peek().is_none() {
                plugins.push(index);
            } else {
                plugin_requirements.extend(requirements);
                plugin_dependencies.push(index);
            }
        } else {
            regular.push(index);
        }
    }

    [
        download_plugins,
        download_dependencies,
        plugins,
        plugin_dependencies,
        regular,
    ]
    .into_iter()
    .flat_map(|group| group.into_iter().rev())
}

fn same_package(entry: &Value, package: &Package) -> bool {
    if entry["version"].as_str() != Some(&package.version) {
        return false;
    }
    match package.installation_source() {
        Some(source) => {
            entry["installation-source"].as_str() == Some(source)
                && entry.get(source) == package.metadata.get(source)
        }
        None => entry["type"].as_str() == Some("metapackage"),
    }
}

fn check_parents(root: &Path, path: &Path) -> Result<()> {
    let mut current = root.to_owned();
    if let Some(parent) = path.parent() {
        for component in parent.components() {
            current.push(component);
            match fs::symlink_metadata(&current) {
                Ok(info) if info.is_dir() => {}
                Ok(_) => {
                    return Err(format!("invalid vendor directory {}", current.display()).into());
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

fn remove_entry(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove_empty(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        result => result,
    }
}

pub(super) fn publish(staging: &Path, vendor: &Path) -> Result<()> {
    if !vendor.is_dir() || fs::read_dir(vendor)?.next().is_none() {
        fs::rename(staging, vendor)?;
        return Ok(());
    }

    let source = CString::new(staging.as_os_str().as_bytes())?;
    let destination = CString::new(vendor.as_os_str().as_bytes())?;
    // Exchange both directory entries in one operation. The previous vendor
    // tree is now inside the staging TempDir and is removed with it.
    #[cfg(target_os = "macos")]
    let status =
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_SWAP) };
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let status = -1;
    if status != 0 {
        return Err(format!(
            "could not exchange existing vendor directory: {}",
            io::Error::last_os_error()
        )
        .into());
    }
    Ok(())
}
