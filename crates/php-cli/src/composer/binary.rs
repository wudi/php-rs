use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::{Captures, Regex, bytes::Regex as BytesRegex};
use serde_json::Value;

use super::{Result, install::Package, relative_path};

fn is_windows_or_wsl() -> bool {
    if cfg!(windows) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if let Ok(version) = fs::read_to_string("/proc/version") {
        let lower = version.to_ascii_lowercase();
        if lower.contains("microsoft") || lower.contains("wsl") {
            return true;
        }
    }
    false
}

pub(super) fn full_compatibility(manifest: &Value) -> Result<bool> {
    let compatibility = env::var("COMPOSER_BIN_COMPAT")
        .ok()
        .filter(|value| !value.is_empty());
    match compatibility.as_deref().or_else(|| {
        manifest
            .pointer("/config/bin-compat")
            .and_then(Value::as_str)
    }) {
        None | Some("auto") => Ok(is_windows_or_wsl()),
        Some("proxy" | "symlink") => Ok(false),
        Some("full") => Ok(true),
        Some(value) => Err(format!(
            "Invalid value for 'bin-compat': {value}. Expected auto, full or proxy"
        )
        .into()),
    }
}

pub(super) fn configured_directory(manifest: &Value, vendor: &Path) -> Option<PathBuf> {
    env::var_os("COMPOSER_BIN_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            manifest
                .pointer("/config/bin-dir")
                .and_then(Value::as_str)
                .map(|value| {
                    PathBuf::from(value.replace("{$vendor-dir}", &vendor.to_string_lossy()))
                })
        })
}

pub(super) fn directory(manifest: &Value, root: &Path, vendor: &Path) -> Result<PathBuf> {
    let configured = configured_directory(manifest, vendor);
    match configured {
        None => Ok(PathBuf::from("bin")),
        Some(path) => {
            let path = root.join(path);
            let path = path
                .strip_prefix(root.join(vendor))
                .map_err(|_| "native installation requires bin-dir inside vendor-dir")?;
            if path.as_os_str().is_empty()
                || !path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err("invalid native bin-dir".into());
            }
            Ok(path.to_path_buf())
        }
    }
}

pub(super) fn install<'a>(
    root: &Path,
    vendor_dir: &Path,
    vendor: &Path,
    bin_dir: &Path,
    packages: impl IntoIterator<Item = &'a Package>,
    warn_on_overwrite: bool,
    full_compatibility: bool,
) -> Result<()> {
    let directory = vendor.join(bin_dir);
    let final_bin_dir = root.join(vendor_dir).join(bin_dir);
    for package in packages {
        if package.is_metapackage() {
            continue;
        }
        let Some(bins) = package.metadata.get("bin").and_then(Value::as_array) else {
            continue;
        };
        let install_path = package.physical_path(root, vendor).canonicalize()?;
        for bin in bins.iter().filter_map(Value::as_str) {
            let warn = |reason| {
                eprintln!(
                    "    Skipped installation of bin {bin} for package {}: {reason}",
                    package.name
                )
            };
            if bin.bytes().any(unsafe_character) {
                warn("the bin path contains invalid characters");
                continue;
            }
            let Some(name) = Path::new(bin).file_name() else {
                warn("the bin path could not be resolved");
                continue;
            };
            let target = match install_path.join(bin).canonicalize() {
                Ok(target) => target,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    warn("file not found in package");
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if !target.is_file() {
                warn("found a directory at that path");
                continue;
            }
            let Ok(canonical) = target.strip_prefix(&install_path) else {
                warn("the bin resolves to a path outside of the package directory");
                continue;
            };
            let declared = Path::new(bin);
            let entry = if declared.is_absolute()
                || declared
                    .components()
                    .any(|part| part == Component::ParentDir)
            {
                canonical
            } else {
                declared
            };
            let (path, relative) = if let Some(custom) = &package.custom_install_path {
                let abs_pkg = if custom.is_absolute() {
                    custom.clone()
                } else {
                    root.join(custom)
                };
                let abs_entry = abs_pkg.join(entry);
                let rel = relative_path(&final_bin_dir, &abs_entry);
                (abs_entry, rel)
            } else {
                let path = package.install_path.join(entry);
                let relative = relative_path(bin_dir, &path);
                (path, relative)
            };
            let autoload = relative_path(bin_dir, Path::new("autoload.php"));
            if full_compatibility
                && directory
                    .as_os_str()
                    .as_encoded_bytes()
                    .iter()
                    .any(|byte| matches!(byte, b'"' | b'\r' | b'\n' | 0x1a))
            {
                warn(
                    "the path contains a double quote or line break, which cannot be used in a Windows bin proxy",
                );
                continue;
            }
            create_directory(vendor, bin_dir)?;
            let link = directory.join(name);
            let mut bytes = Vec::new();
            File::open(&target)?.take(500).read_to_end(&mut bytes)?;
            let batch_only = full_compatibility && path.extension().is_some_and(|ext| ext == "bat");
            let is_phpunit = normalize_vendor_rel(&path) == "phpunit/phpunit/phpunit";
            let body = if batch_only {
                batch_proxy(&bytes, &relative, name)
            } else {
                proxy(&bytes, &relative, &autoload, is_phpunit)
            };
            let Some(permissions) = write_proxy(&link, &body)? else {
                if warn_on_overwrite {
                    warn("name conflicts with an existing file");
                }
                continue;
            };
            if full_compatibility && !batch_only {
                let batch = batch_name(name);
                let body = batch_proxy(&bytes, &relative, name);
                if write_proxy(&directory.join(batch), &body)?.is_none() {
                    warn("a .bat proxy was already installed");
                }
            }
            #[cfg(unix)]
            fs::set_permissions(target, permissions)?;
            #[cfg(not(unix))]
            let _ = permissions;
        }
    }
    Ok(())
}

fn normalize_vendor_rel(path: &Path) -> String {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop();
            }
            Component::CurDir => {}
            _ => {}
        }
    }
    parts.join("/")
}

pub(super) fn batch_name(name: &std::ffi::OsStr) -> std::ffi::OsString {
    let mut batch = name.to_owned();
    batch.push(".bat");
    batch
}

fn write_proxy(path: &Path, contents: &str) -> Result<Option<fs::Permissions>> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o777);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    file.write_all(contents.as_bytes())?;
    Ok(Some(file.metadata()?.permissions()))
}

fn create_directory(vendor: &Path, bin_dir: &Path) -> Result<()> {
    let mut current = vendor.to_path_buf();
    for component in bin_dir.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(format!("invalid bin directory: {}", current.display()).into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&current)?,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn unsafe_character(byte: u8) -> bool {
    byte.is_ascii_control() || b"*$\x60\"&^|<>()%!;".contains(&byte)
}

fn shebang_caller(line: &[u8]) -> Option<String> {
    static SHEBANG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^#!(?:/[a-zA-Z0-9_.+-]+)*/([a-zA-Z0-9_.+][a-zA-Z0-9_.+-]*(?:[ \t].*)?)$")
            .unwrap()
    });
    static ENV: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^env[ \t]+(?:-S[ \t]*)?").unwrap());
    let line = std::str::from_utf8(line)
        .ok()?
        .trim_end_matches([' ', '\t', '\r', '\n']);
    let captures = SHEBANG.captures(line)?;
    let caller = captures.get(1)?.as_str();
    if caller.bytes().any(unsafe_character) {
        return None;
    }
    let caller = ENV.replace(caller, "");
    match caller.as_ref() {
        "" | "env" => None,
        caller if caller.starts_with('-') => Some(format!("env {caller}")),
        _ => Some(caller.into_owned()),
    }
}

fn is_php(caller: &str) -> bool {
    static PHP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^php[0-9.]*(?:[ \t]|$)").unwrap());
    PHP.is_match(caller)
}

fn batch_proxy(bytes: &[u8], relative: &Path, name: &std::ffi::OsStr) -> String {
    let caller = if matches!(
        relative.extension().and_then(|ext| ext.to_str()),
        Some("bat" | "exe")
    ) {
        "call".to_owned()
    } else {
        let first_line = bytes
            .split(|byte| *byte == b'\n')
            .next()
            .unwrap_or_default();
        shebang_caller(first_line).unwrap_or_else(|| "php".into())
    };
    let target = if is_php(&caller) {
        Path::new(name)
    } else {
        relative
    };
    let target = target.to_string_lossy().replace('%', "%%");
    format!(
        "@ECHO OFF\r\nsetlocal DISABLEDELAYEDEXPANSION\r\nSET \"BIN_TARGET=%~dp0/{target}\"\r\nSET \"COMPOSER_RUNTIME_BIN_DIR=%~dp0\"\r\n{caller} \"%BIN_TARGET%\" %*\r\n"
    )
}

fn proxy(bytes: &[u8], relative: &Path, autoload: &Path, is_phpunit: bool) -> String {
    static PHP: LazyLock<BytesRegex> =
        LazyLock::new(|| BytesRegex::new(r"^(#![^\n]*\n)?[\r\n\t ]*<\?php").unwrap());
    let Some(captures) = PHP.captures(bytes) else {
        static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@DIR@|@FILE@").unwrap());
        let dir = shell_quote(
            &relative
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_string_lossy(),
        );
        let file = shell_quote(
            &relative
                .file_name()
                .expect("binary filename")
                .to_string_lossy(),
        );
        return MARKER
            .replace_all(
                include_str!("runtime/bin-proxy.sh"),
                |markers: &Captures| {
                    if &markers[0] == "@DIR@" {
                        dir.as_str()
                    } else {
                        file.as_str()
                    }
                },
            )
            .into_owned();
    };
    let shebang = captures
        .get(1)
        .filter(|line| shebang_caller(line.as_bytes()).is_some_and(|caller| is_php(&caller)))
        .and_then(|line| std::str::from_utf8(line.as_bytes()).ok())
        .map(|line| line.trim_end_matches([' ', '\t', '\r', '\n']))
        .unwrap_or("#!/usr/bin/env php");
    let target = php_path(relative);
    let autoload = php_path(autoload);
    let comment = relative.to_string_lossy().replace("*/", "* /");
    let mut globals = format!(
        "$GLOBALS['_composer_bin_dir'] = __DIR__;\n$GLOBALS['_composer_autoload_path'] = {autoload};\n"
    );
    let (phpunit_hack1, phpunit_hack2) = if is_phpunit {
        globals.push_str(&format!(
            "$GLOBALS['__PHPUNIT_ISOLATION_EXCLUDE_LIST'] = $GLOBALS['__PHPUNIT_ISOLATION_BLACKLIST'] = array(realpath({target}));\n"
        ));
        (
            "'phpvfscomposer://'.",
            "\n                $data = str_replace('__DIR__', var_export(dirname($this->realpath), true), $data);\n                $data = str_replace('__FILE__', var_export($this->realpath, true), $data);",
        )
    } else {
        ("", "")
    };
    let stream = captures.get(1).is_some();
    let hint = if stream {
        " using a stream wrapper to prevent the shebang from being output on PHP<8\n *"
    } else {
        ""
    };
    let wrapper = if stream {
        concat!(include_str!("runtime/bin-stream-wrapper.php.inc"), "\n")
            .replace("@TARGET@", &target)
            .replace("@PHPUNIT_HACK1@", phpunit_hack1)
            .replace("@PHPUNIT_HACK2@", phpunit_hack2)
    } else {
        "\n".to_owned()
    };
    format!(
        "{shebang}\n<?php\n\n/**\n * Proxy PHP file generated by Composer\n *\n * This file includes the referenced bin path ({comment})\n *{hint}\n * @generated\n */\n\nnamespace Composer;\n\n{globals}\n{wrapper}return include {target};\n"
    )
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn php_path(path: &Path) -> String {
    let parent_count = path
        .components()
        .take_while(|part| *part == Component::ParentDir)
        .count();
    let mut result = String::from("__DIR__ . ");
    if parent_count > 0 {
        result.push_str(&super::metadata::php_string(&"/..".repeat(parent_count)));
        result.push('.');
    }
    let suffix: PathBuf = path.components().skip(parent_count).collect();
    result.push_str(&super::metadata::php_string(&format!(
        "/{}",
        suffix.to_string_lossy()
    )));
    result
}
