use std::collections::BTreeMap;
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
    metadata,
};

pub(super) struct Plan<'a> {
    pub(super) downloads: Vec<&'a Package>,
    previous: Vec<&'a Value>,
    installs: usize,
    updates: usize,
    removals: usize,
}

impl<'a> Plan<'a> {
    pub(super) fn build(
        vendor: &Path,
        previous: Option<&'a Value>,
        packages: &'a [Package],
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
                if !valid_path {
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
        };
        for package in packages {
            let needs_files = !package.is_metapackage();
            match old.remove(&package.name) {
                Some(entry)
                    if (!needs_files || vendor.join(&package.name).is_dir())
                        && same_package(entry, package) => {}
                Some(entry) => {
                    plan.updates += 1;
                    plan.previous.push(entry);
                    if needs_files {
                        plan.downloads.push(package);
                    }
                }
                None => {
                    plan.installs += 1;
                    if needs_files {
                        plan.downloads.push(package);
                    }
                }
            }
        }
        plan.removals = old.len();
        plan.previous.extend(old.into_values());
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
                "Package operations: {} installs, {} updates, {} removals",
                self.installs, self.updates, self.removals
            );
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
                        let relative = bin_dir.join(bin);
                        check_parents(staging, &relative)?;
                        let proxy = staging.join(relative);
                        // A directory may be an unrelated user-created entry.
                        if !fs::symlink_metadata(&proxy).is_ok_and(|info| info.is_dir()) {
                            remove_entry(&proxy)?;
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
