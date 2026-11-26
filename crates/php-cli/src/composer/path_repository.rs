use std::env;
#[cfg(unix)]
use std::ffi::{CStr, CString};
use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::fs;
#[cfg(unix)]
use std::mem::MaybeUninit;
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

#[cfg(not(unix))]
fn symlink<P: AsRef<Path>, Q: AsRef<Path>>(original: P, link: Q) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if original.as_ref().is_dir() {
            std::os::windows::fs::symlink_dir(original, link)
        } else {
            std::os::windows::fs::symlink_file(original, link)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (original, link);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use super::{Result, install::Package, lockfile::Json, relative_path, version};

pub(super) fn packages(
    root: &Path,
    definition: &Value,
    ordered: Option<&Json>,
) -> Result<Vec<Value>> {
    let url = definition["url"]
        .as_str()
        .ok_or("path repository has no URL")?;
    let url = expand_path(url);
    let configured = &definition["options"];
    let relative = configured["relative"]
        .as_bool()
        .unwrap_or(!Path::new(&url).is_absolute());
    let default_relative = Json::Bool(relative);
    let mut options: IndexMap<&str, &Json> = match ordered.and_then(|repo| repo.get("options")) {
        Some(Json::Object(entries)) => entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect(),
        _ => IndexMap::new(),
    };
    if options
        .get("relative")
        .is_none_or(|value| matches!(value, Json::Null))
    {
        options.insert("relative", &default_relative);
    }
    let mut serialized = String::new();
    write!(serialized, "a:{}:{{", options.len())?;
    for (key, value) in options {
        serialize_key(&mut serialized, key);
        serialize_php(&mut serialized, value);
    }
    serialized.push('}');

    let reference = configured["reference"].as_str().unwrap_or("auto");
    let mut packages = Vec::new();
    let paths = directories(root, &url)?;
    if paths.is_empty() {
        let prefix = url.split_once(['*', '{', '}']).map(|(before, _)| {
            Path::new(before.rsplit_once('/').map_or(".", |(parent, _)| {
                if parent.is_empty() && before.starts_with('/') {
                    "/"
                } else {
                    parent
                }
            }))
        });
        if !prefix.is_some_and(|prefix| root.join(prefix).is_dir()) {
            return Err(format!(
                "The `url` supplied for the path ({url}) repository does not exist"
            )
            .into());
        }
    }
    for url in paths {
        let path = root.join(&url).canonicalize()?;
        let manifest = path.join("composer.json");
        let bytes = match fs::read(&manifest) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let mut package = super::install::json_from_bytes(&manifest, &bytes)?;
        let fields = package
            .as_object_mut()
            .ok_or("invalid path package composer.json")?;
        let name = fields
            .get("name")
            .and_then(Value::as_str)
            .ok_or("path package has no name")?;
        let mut dist =
            json!({"type": "path", "url": url.to_str().ok_or("path repository URL is not UTF-8")?});
        if reference == "auto" || reference == "config" {
            let commit = (reference == "auto" && path.join(".git").is_dir())
                .then(|| git(&path, &["rev-parse", "HEAD"]))
                .flatten();
            dist["reference"] = json!(commit.unwrap_or_else(|| {
                let mut digest = Sha1::new();
                digest.update(&bytes);
                digest.update(serialized.as_bytes());
                hex::encode(digest.finalize())
            }));
        }
        let pretty = configured["versions"][name]
            .as_str()
            .or_else(|| fields.get("version").and_then(Value::as_str))
            .map(str::to_owned)
            .unwrap_or_else(|| infer_version(root, &path));
        // Path packages are loaded from project manifests, which can contain
        // root-only configuration that Composer does not write to a lock.
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "name"
                    | "version"
                    | "type"
                    | "target-dir"
                    | "source"
                    | "require"
                    | "require-dev"
                    | "provide"
                    | "replace"
                    | "conflict"
                    | "suggest"
                    | "time"
                    | "default-branch"
                    | "bin"
                    | "extra"
                    | "autoload"
                    | "autoload-dev"
                    | "notification-url"
                    | "include-path"
                    | "php-ext"
                    | "archive"
                    | "scripts"
                    | "license"
                    | "authors"
                    | "description"
                    | "homepage"
                    | "keywords"
                    | "repositories"
                    | "support"
                    | "funding"
                    | "abandoned"
            )
        });
        fields.insert("dist".into(), dist);
        fields.insert("version".into(), json!(pretty));
        let mut transport = json!({"relative": relative});
        if let Some(symlink) = configured["symlink"].as_bool() {
            transport["symlink"] = json!(symlink);
        }
        fields.insert("transport-options".into(), transport);
        packages.push(package);
    }
    Ok(packages)
}

fn expand_path(url: &str) -> String {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:\$([A-Za-z0-9_]+)|%([A-Za-z0-9_]+)%)").unwrap());
    if let Some(tail) = url.strip_prefix("~/") {
        return Path::new(&env::var("HOME").unwrap_or_default())
            .join(tail)
            .to_string_lossy()
            .into();
    }
    PREFIX
        .replace(url, |captures: &regex::Captures<'_>| {
            env::var(
                captures
                    .get(1)
                    .or_else(|| captures.get(2))
                    .unwrap()
                    .as_str(),
            )
            .unwrap_or_default()
        })
        .into_owned()
}

#[cfg(unix)]
fn directories(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    #[cfg(target_os = "macos")]
    const BRACE: libc::c_int = 128; // GLOB_BRACE in the Darwin glob.h.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    const BRACE: libc::c_int = libc::GLOB_BRACE;
    #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
    const BRACE: libc::c_int = 0;

    if BRACE == 0 && pattern.contains(['{', '}']) {
        return Err("path repository brace patterns are unavailable on this platform".into());
    }
    let absolute = Path::new(pattern).is_absolute();
    let prefix = root
        .as_os_str()
        .as_bytes()
        .strip_suffix(b"/")
        .unwrap_or(root.as_os_str().as_bytes());
    let mut expression = Vec::new();
    if !absolute {
        for &byte in prefix {
            if b"\\*?[]{}".contains(&byte) {
                expression.push(b'\\');
            }
            expression.push(byte);
        }
        expression.push(b'/');
    }
    expression.extend_from_slice(pattern.as_bytes());
    let expression = CString::new(expression)?;
    // glob initializes the result, including on a no-match result.
    let mut matches = MaybeUninit::<libc::glob_t>::zeroed();
    let status = unsafe {
        libc::glob(
            expression.as_ptr(),
            BRACE | libc::GLOB_MARK,
            None,
            matches.as_mut_ptr(),
        )
    };
    let mut matches = unsafe { matches.assume_init() };
    let mut paths = Vec::new();
    if status == 0 {
        for index in 0..matches.gl_pathc as usize {
            // gl_pathv contains gl_pathc NUL-terminated strings owned by matches.
            let matched = unsafe { CStr::from_ptr(*matches.gl_pathv.add(index)) }.to_bytes();
            let Some(directory) = matched.strip_suffix(b"/") else {
                continue;
            };
            let directory = if absolute {
                if directory.is_empty() {
                    b"/"
                } else {
                    directory
                }
            } else {
                let Some(directory) = directory
                    .strip_prefix(prefix)
                    .and_then(|path| path.strip_prefix(b"/"))
                else {
                    continue;
                };
                directory
            };
            paths.push(PathBuf::from(OsString::from_vec(directory.to_vec())));
        }
    }
    unsafe { libc::globfree(&mut matches) };
    if status != 0 && status != libc::GLOB_NOMATCH {
        return Err(format!("could not expand path repository pattern {pattern}").into());
    }
    Ok(paths)
}

#[cfg(not(unix))]
fn directories(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let absolute = Path::new(pattern).is_absolute();
    let full = if absolute {
        pattern.to_owned()
    } else {
        format!("{}/{}", root.display(), pattern)
    };
    let matches = php_engine::glob::glob_bytes(
        full.as_bytes(),
        php_engine::glob::GLOB_BRACE | php_engine::glob::GLOB_ONLYDIR,
    )?;
    let mut paths = Vec::new();
    for matched in matches {
        let path = PathBuf::from(String::from_utf8_lossy(&matched).into_owned());
        if !path.is_dir() {
            continue;
        }
        if absolute {
            paths.push(path);
        } else if let Ok(rel) = path.strip_prefix(root) {
            paths.push(rel.to_owned());
        }
    }
    Ok(paths)
}

fn serialize_key(output: &mut String, key: &str) {
    if let Ok(value) = key.parse::<i64>()
        && value.to_string() == key
    {
        write!(output, "i:{value};").unwrap();
    } else {
        write!(output, "s:{}:\"{key}\";", key.len()).unwrap();
    }
}

fn serialize_php(output: &mut String, value: &Json) {
    match value {
        Json::Null => output.push_str("N;"),
        Json::Bool(value) => write!(output, "b:{};", u8::from(*value)).unwrap(),
        Json::Integer(value) => write!(output, "i:{value};").unwrap(),
        Json::Unsigned(value) => serialize_php(output, &Json::Float(*value as f64)),
        Json::Float(value) => {
            write!(output, "d:{};", php_engine::vm::fmt::gcvt(*value, -1, 'E')).unwrap()
        }
        Json::Text(text) => write!(output, "s:{}:\"{text}\";", text.len()).unwrap(),
        Json::List(values) => {
            write!(output, "a:{}:{{", values.len()).unwrap();
            for (index, value) in values.iter().enumerate() {
                write!(output, "i:{index};").unwrap();
                serialize_php(output, value);
            }
            output.push('}');
        }
        Json::Object(values) => {
            write!(output, "a:{}:{{", values.len()).unwrap();
            for (key, value) in values {
                serialize_key(output, key);
                serialize_php(output, value);
            }
            output.push('}');
        }
    }
}

fn git(path: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
}

fn infer_version(root: &Path, source: &Path) -> String {
    static NUMERIC_BRANCH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^v?([0-9]+(?:\.[0-9]+){0,2})(?:\.[xX*])?$").unwrap());
    let Some(head) = git(source, &["rev-parse", "HEAD"]) else {
        return "dev-main".to_owned();
    };
    if let Ok(pretty) = env::var("COMPOSER_ROOT_VERSION")
        && git(root, &["rev-parse", "HEAD"]).as_ref() == Some(&head)
    {
        return pretty;
    }
    if let Some(branch) = git(source, &["symbolic-ref", "--short", "HEAD"]) {
        return NUMERIC_BRANCH.captures(&branch).map_or_else(
            || format!("dev-{branch}"),
            |parts| format!("{}.x-dev", &parts[1]),
        );
    }
    git(source, &["describe", "--exact-match", "--tags"])
        .filter(|tag| version::normalize(tag).is_some())
        .unwrap_or_else(|| format!("dev-{head}"))
}

pub(super) fn install(
    root: &Path,
    vendor: &Path,
    staging: Option<&Path>,
    package: &Package,
) -> Result<()> {
    let source = root
        .join(&package.url)
        .canonicalize()
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| {
            format!(
                "Source path \"{}\" is not found for package {}",
                package.url, package.name
            )
        })?;
    let physical_vendor = vendor
        .parent()
        .expect("vendor has a parent")
        .canonicalize()?
        .join(vendor.file_name().expect("vendor directory name"));
    if physical_vendor.starts_with(&source) || source.starts_with(&physical_vendor) {
        return Err(format!(
            "{}: path package source and vendor directory overlap",
            package.name
        )
        .into());
    }
    let Some(staging) = staging else {
        return Ok(());
    };
    let destination = package.physical_path(root, staging);
    let parent = destination
        .parent()
        .expect("package has a vendor directory");
    fs::create_dir_all(parent)?;
    let transport = package
        .metadata
        .get("transport-options")
        .unwrap_or(&Value::Null);
    let force = transport["symlink"].as_bool();
    let mirror =
        env::var_os("COMPOSER_MIRROR_PATH_REPOS").is_some_and(|value| value != "" && value != "0");
    if force.unwrap_or(!mirror) {
        let target = if transport["relative"] != false {
            relative_path(&parent.canonicalize()?, &source)
        } else {
            source.clone()
        };
        let mut target = target.into_os_string();
        target.push("/");
        match symlink(target, &destination) {
            Ok(()) => {
                eprintln!(
                    "  - Installing {} ({}): Symlinking from {}",
                    package.name, package.version, package.url
                );
                return Ok(());
            }
            Err(error) if force == Some(true) => return Err(error.into()),
            Err(_) => {}
        }
    }
    eprintln!(
        "  - Installing {} ({}): Mirroring from {}",
        package.name, package.version, package.url
    );
    mirror_package(&source, &destination)
}

pub(super) fn mirror_package(source: &Path, destination: &Path) -> Result<()> {
    let mut builder = GitignoreBuilder::new(source);
    for pattern in export_ignores(source)? {
        let _ = builder.add_line(None, &pattern);
    }
    let exclusions = builder.build()?;
    fs::create_dir(destination)?;
    mirror_tree(source, source, destination, &exclusions)?;
    Ok(())
}

pub(super) fn export_ignores(source: &Path) -> Result<Vec<String>> {
    let attributes = match fs::read_to_string(source.join(".gitattributes")) {
        Ok(attributes) => attributes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(attributes
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pattern = fields.next()?;
            let action = fields.next()?;
            if fields.next().is_some() {
                return None;
            }
            match action {
                "export-ignore" => Some(pattern.into()),
                "-export-ignore" => Some(format!("!{pattern}")),
                _ => None,
            }
        })
        .collect())
}

pub(super) fn vcs_metadata(name: &OsStr) -> bool {
    [
        ".svn",
        "_svn",
        "CVS",
        "_darcs",
        ".arch-params",
        ".monotone",
        ".bzr",
        ".git",
        ".hg",
    ]
    .iter()
    .any(|item| name == OsStr::new(item))
}

fn mirror_tree(
    root: &Path,
    source: &Path,
    destination: &Path,
    exclusions: &Gitignore,
) -> Result<()> {
    let mut entries = fs::read_dir(source)?.peekable();
    if entries.peek().is_none()
        && !exclusions
            .matched_path_or_any_parents(source, true)
            .is_ignore()
    {
        fs::create_dir_all(destination)?;
    }
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if vcs_metadata(&name) {
            continue;
        }
        let source = entry.path();
        let target = destination.join(name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            mirror_tree(root, &source, &target, exclusions)?;
        } else if kind.is_symlink() {
            if source.canonicalize().is_ok_and(|path| {
                path.starts_with(root)
                    && !exclusions
                        .matched_path_or_any_parents(&path, path.is_dir())
                        .is_ignore()
            }) {
                fs::create_dir_all(destination)?;
                symlink(fs::read_link(source)?, target)?;
            }
        } else if kind.is_file()
            && !exclusions
                .matched_path_or_any_parents(&source, false)
                .is_ignore()
        {
            fs::create_dir_all(destination)?;
            fs::copy(source, target)?;
        }
    }
    Ok(())
}
