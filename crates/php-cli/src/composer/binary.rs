use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::{Captures, Regex, bytes::Regex as BytesRegex};
use serde_json::Value;

use super::{Result, install::Package, relative_path};

pub(super) fn directory(manifest: &Value, root: &Path, vendor: &Path) -> Result<PathBuf> {
    let compatibility = env::var("COMPOSER_BIN_COMPAT").ok().or_else(|| {
        manifest
            .pointer("/config/bin-compat")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    if !matches!(compatibility.as_deref(), None | Some("auto" | "proxy")) {
        return Err("native installation currently supports bin-compat auto and proxy".into());
    }
    let configured = env::var_os("COMPOSER_BIN_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            manifest
                .pointer("/config/bin-dir")
                .and_then(Value::as_str)
                .map(|value| {
                    PathBuf::from(value.replace("{$vendor-dir}", &vendor.to_string_lossy()))
                })
        });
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

pub(super) fn install(
    vendor: &Path,
    bin_dir: &Path,
    packages: &[Package],
    warn_on_overwrite: bool,
) -> Result<()> {
    let directory = vendor.join(bin_dir);
    for package in packages {
        if package.is_metapackage() {
            continue;
        }
        let Some(bins) = package.metadata.get("bin").and_then(Value::as_array) else {
            continue;
        };
        let install_path = vendor.join(&package.name).canonicalize()?;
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
            let Ok(package_relative) = target.strip_prefix(&install_path) else {
                warn("the bin resolves to a path outside of the package directory");
                continue;
            };
            create_directory(vendor, bin_dir)?;
            let link = directory.join(name);
            let relative = relative_path(bin_dir, &Path::new(&package.name).join(package_relative));
            let autoload = relative_path(bin_dir, Path::new("autoload.php"));
            let contents = proxy(&target, &relative, &autoload)?;
            let mut file = match OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o777)
                .open(&link)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if warn_on_overwrite {
                        warn("name conflicts with an existing file");
                    }
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            file.write_all(contents.as_bytes())?;
            fs::set_permissions(target, file.metadata()?.permissions())?;
        }
    }
    Ok(())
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

fn proxy(target: &Path, relative: &Path, autoload: &Path) -> Result<String> {
    static PHP: LazyLock<BytesRegex> =
        LazyLock::new(|| BytesRegex::new(r"^(#![^\n]*\n)?[\r\n\t ]*<\?php").unwrap());
    static SHEBANG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^#!(?:/[a-zA-Z0-9_.+-]+)*/((?:env[ \t]+(?:-S[ \t]*)?)?php[0-9.]*(?:[ \t].*)?)$",
        )
        .unwrap()
    });
    let mut bytes = Vec::new();
    File::open(target)?.take(500).read_to_end(&mut bytes)?;
    let Some(captures) = PHP.captures(&bytes) else {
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
        return Ok(MARKER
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
            .into_owned());
    };
    let shebang = captures
        .get(1)
        .and_then(|line| std::str::from_utf8(line.as_bytes()).ok())
        .map(str::trim_end)
        .filter(|line| {
            SHEBANG.captures(line).is_some_and(|matched| {
                !matched[1]
                    .bytes()
                    .any(|byte| byte != b'\t' && unsafe_character(byte))
            })
        })
        .unwrap_or("#!/usr/bin/env php");
    let target = php_path(relative);
    let autoload = php_path(autoload);
    let comment = relative.to_string_lossy().replace("*/", "* /");
    let stream = captures.get(1).is_some();
    let hint = if stream {
        " using a stream wrapper to prevent the shebang from being output on PHP<8\n *"
    } else {
        ""
    };
    let wrapper = if stream {
        concat!(include_str!("runtime/bin-stream-wrapper.php.inc"), "\n")
            .replace("@TARGET@", &target)
    } else {
        "\n".to_owned()
    };
    Ok(format!(
        "{shebang}\n<?php\n\n/**\n * Proxy PHP file generated by Composer\n *\n * This file includes the referenced bin path ({comment})\n *{hint}\n * @generated\n */\n\nnamespace Composer;\n\n$GLOBALS['_composer_bin_dir'] = __DIR__;\n$GLOBALS['_composer_autoload_path'] = {autoload};\n\n{wrapper}return include {target};\n"
    ))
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
