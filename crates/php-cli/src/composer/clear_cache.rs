use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde_json::Value;

use super::{
    Result,
    cache::{CachePaths, cache_ttl, read_only, tree_path},
};

pub(super) fn gc_files_cache(files_dir: &Path, manifest: &Value) -> Result<()> {
    if read_only(manifest) {
        return Ok(());
    }
    let files_ttl = cache_ttl(manifest, true);
    let now = SystemTime::now();
    if let Ok(resolved) = files_dir.canonicalize() {
        collect_files(&resolved, now, files_ttl, archive_budget(manifest)?)?;
    }
    let trees = tree_path(files_dir);
    if fs::symlink_metadata(&trees).is_ok_and(|info| info.is_dir()) {
        collect_directories(&trees, now, files_ttl, |name| {
            name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
        })?;
    }
    Ok(())
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut gc = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--gc") => gc = true,
            Some("--help" | "-h") => {
                println!("Usage: php-rs composer clear-cache [--gc] [--working-dir DIR]");
                return Ok(ExitCode::SUCCESS);
            }
            Some("--no-interaction" | "--no-ansi" | "-n") => {}
            Some("--working-dir" | "-d") => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(arg) if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into()
            }
            _ => {
                return Err(
                    format!("unsupported clear-cache option: {}", arg.to_string_lossy()).into(),
                );
            }
        }
    }
    let project = directory.canonicalize()?;
    let manifest = match fs::read(super::manifest_path(&project)) {
        Ok(source) => serde_json::from_slice(&source)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Null,
        Err(error) => return Err(error.into()),
    };
    let paths = CachePaths::from_config(&project, &manifest);
    let readonly = read_only(&manifest);
    let home = env::var_os("HOME").and_then(|value| PathBuf::from(value).canonicalize().ok());
    let ttl = cache_ttl(&manifest, false);
    let files_ttl = cache_ttl(&manifest, true);
    let now = SystemTime::now();
    for (name, path) in [
        ("cache-vcs-dir", paths.vcs.as_deref()),
        ("cache-repo-dir", paths.repo.as_deref()),
        ("cache-files-dir", paths.files.as_deref()),
        ("cache-dir", paths.base.as_deref()),
    ] {
        if gc && name == "cache-dir" {
            continue;
        }
        let Some(path) = path else {
            eprintln!("Cache is not enabled ({name}): ");
            continue;
        };
        if path.starts_with("/dev/null") {
            eprintln!("Cache is not enabled ({name}): {}", path.display());
            continue;
        }
        if let Ok(resolved) = path.canonicalize() {
            eprintln!(
                "{} cache ({name}): {}",
                if gc { "Garbage-collecting" } else { "Clearing" },
                resolved.display()
            );
            if !readonly {
                if resolved.parent().is_none()
                    || project.starts_with(&resolved)
                    || home
                        .as_ref()
                        .is_some_and(|home| home.starts_with(&resolved))
                {
                    return Err(format!(
                        "refusing to clear unsafe cache path {}",
                        resolved.display()
                    )
                    .into());
                }
                if !gc {
                    empty_directory(&resolved)?;
                } else {
                    match name {
                        "cache-files-dir" => {
                            collect_files(&resolved, now, files_ttl, archive_budget(&manifest)?)?
                        }
                        "cache-repo-dir" => collect_files(&resolved, now, ttl, 1024 * 1024 * 1024)?,
                        "cache-vcs-dir" => collect_directories(&resolved, now, ttl, |_| true)?,
                        _ => unreachable!(),
                    }
                }
            }
        } else {
            eprintln!("Cache directory does not exist ({name}): ");
        }
        if name == "cache-files-dir" && !readonly {
            // This is a sibling of the configured archive cache. Use the
            // configured spelling, since that is how the installer derives it.
            let trees = tree_path(path);
            if fs::symlink_metadata(&trees).is_ok_and(|info| info.is_dir()) {
                if gc {
                    collect_directories(&trees, now, files_ttl, |name| {
                        name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
                    })?;
                } else {
                    fs::remove_dir_all(trees)?;
                }
            }
        }
    }
    eprintln!(
        "{}",
        if gc {
            "All caches garbage-collected."
        } else {
            "All caches cleared."
        }
    );
    Ok(ExitCode::SUCCESS)
}

fn empty_directory(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(super) fn archive_budget(manifest: &Value) -> Result<u64> {
    static SIZE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*([0-9.]+)\s*([kmg])?(?:i?b)?\s*$").unwrap());
    let value = &manifest["config"]["cache-files-maxsize"];
    if value.is_null() {
        return Ok(300 * 1024 * 1024);
    }
    if let Some(bytes) = value.as_u64() {
        return Ok(bytes);
    }
    let text = value.as_str().ok_or("invalid cache-files-maxsize")?;
    let parts = SIZE.captures(text).ok_or("invalid cache-files-maxsize")?;
    let unit = match parts
        .get(2)
        .map(|unit| unit.as_str().to_ascii_lowercase())
        .as_deref()
    {
        Some("g") => 1024_u64.pow(3),
        Some("m") => 1024_u64.pow(2),
        Some("k") => 1024,
        _ => 1,
    };
    Ok((parts[1].parse::<f64>()? * unit as f64) as u64)
}

fn collect_files(path: &Path, now: SystemTime, ttl: Duration, budget: u64) -> io::Result<()> {
    let mut pending = vec![path.to_owned()];
    let mut survivors = Vec::new();
    let mut size = 0_u64;
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = entry.path();
            let info = match fs::symlink_metadata(&path) {
                Ok(info) => info,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if info.is_dir() {
                pending.push(path);
            } else if info.is_file() {
                if expired(&info, now, ttl) && unlink_same(&path, &info)? {
                    continue;
                }
                size = size.saturating_add(info.len());
                survivors.push((
                    info.accessed().unwrap_or(SystemTime::UNIX_EPOCH),
                    path,
                    info,
                ));
            }
        }
    }
    if size > budget {
        survivors.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
        for (_, path, info) in survivors {
            if size <= budget {
                break;
            }
            if unlink_same(&path, &info)? {
                size = size.saturating_sub(info.len());
            }
        }
    }
    Ok(())
}

fn unlink_same(path: &Path, before: &fs::Metadata) -> io::Result<bool> {
    let same = fs::symlink_metadata(path).is_ok_and(|current| {
        #[cfg(unix)]
        let same_id = current.dev() == before.dev() && current.ino() == before.ino();
        #[cfg(not(unix))]
        let same_id = current.len() == before.len();
        same_id && current.modified().ok() == before.modified().ok()
    });
    if same {
        match fs::remove_file(path) {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn collect_directories(
    path: &Path,
    now: SystemTime,
    ttl: Duration,
    eligible: impl Fn(&str) -> bool,
) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let info = match fs::symlink_metadata(entry.path()) {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if info.is_dir()
            && entry.file_name().to_str().is_some_and(&eligible)
            && expired(&info, now, ttl)
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn expired(info: &fs::Metadata, now: SystemTime, ttl: Duration) -> bool {
    info.modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= ttl)
}
