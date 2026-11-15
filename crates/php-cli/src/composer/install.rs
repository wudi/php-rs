use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use curl::easy::Easy;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use super::Result;

#[derive(Default)]
struct Options {
    directory: PathBuf,
    no_dev: bool,
    no_scripts: bool,
    no_plugins: bool,
    no_autoloader: bool,
}

struct Package {
    name: String,
    version: String,
    url: String,
    checksum: String,
    dev: bool,
    metadata: Map<String, Value>,
}

pub(super) fn help() {
    println!("Usage: php-rs composer install [--working-dir DIR] [--no-dev] --no-autoloader");
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<()> {
    let Some(options) = parse_options(args)? else {
        return Ok(());
    };
    let root = options.directory.canonicalize()?;
    let manifest = read_json(&root.join("composer.json"))?;
    let lock = read_json(&root.join("composer.lock"))?;
    if !options.no_scripts && manifest.get("scripts").is_some() {
        return Err("project scripts require --no-scripts for the native installer".into());
    }
    if !options.no_autoloader {
        return Err("native autoloader generation is unavailable; use --no-autoloader".into());
    }
    let packages = locked_packages(&lock, &options)?;
    let vendor_dir = env::var_os("COMPOSER_VENDOR_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            manifest
                .pointer("/config/vendor-dir")
                .and_then(Value::as_str)
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from("vendor"));
    if vendor_dir.as_os_str().is_empty()
        || !vendor_dir
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("native installation requires a relative vendor directory".into());
    }
    let vendor = root.join(vendor_dir);
    let parent = vendor.parent().expect("vendor has a parent");
    let installed = installed_metadata(&packages, !options.no_dev);
    let installed_path = vendor.join("composer/installed.json");
    if let Ok(existing) = read_json(&installed_path)
        && existing == installed
        && packages
            .iter()
            .all(|package| vendor.join(&package.name).is_dir())
    {
        eprintln!("Nothing to install, update or remove");
        return Ok(());
    }
    if vendor.symlink_metadata().is_ok() && fs::read_dir(&vendor)?.next().is_some() {
        return Err("native installation currently requires an empty vendor directory".into());
    }

    eprintln!("Installing dependencies from lock file");
    eprintln!(
        "Package operations: {} installs, 0 updates, 0 removals",
        packages.len()
    );
    fs::create_dir_all(parent)?;
    let work = tempfile::tempdir_in(parent)?;
    let staging = work.path().join("vendor");
    fs::create_dir(&staging)?;
    let secure_http = manifest
        .pointer("/config/secure-http")
        .and_then(Value::as_bool)
        != Some(false);
    for package in &packages {
        install_package(package, work.path(), &staging, secure_http)?;
    }
    let composer = staging.join("composer");
    fs::create_dir_all(&composer)?;
    let mut output = File::create(composer.join("installed.json"))?;
    serde_json::to_writer_pretty(&mut output, &installed)?;
    output.write_all(b"\n")?;
    fs::rename(staging, vendor)?;
    Ok(())
}

fn parse_options(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>> {
    let mut options = Options {
        directory: PathBuf::from("."),
        ..Options::default()
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                help();
                return Ok(None);
            }
            Some("--no-dev") => options.no_dev = true,
            Some("--dev") => options.no_dev = false,
            Some("--no-scripts") => options.no_scripts = true,
            Some("--no-plugins") => options.no_plugins = true,
            Some("--no-autoloader") => options.no_autoloader = true,
            Some("--no-interaction" | "-n" | "--no-progress" | "--no-ansi" | "--prefer-dist") => {}
            Some("--working-dir" | "-d") => {
                options.directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(arg) if arg.starts_with("--working-dir=") => {
                options.directory = arg["--working-dir=".len()..].into();
            }
            _ => {
                return Err(
                    format!("unsupported install option: {}", arg.to_string_lossy()).into(),
                );
            }
        }
    }
    Ok(Some(options))
}

fn read_json(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    if !value.is_object() {
        return Err(format!("{}: expected a JSON object", path.display()).into());
    }
    Ok(value)
}

fn locked_packages(lock: &Value, options: &Options) -> Result<Vec<Package>> {
    let mut packages = Vec::new();
    for (key, dev) in [("packages", false), ("packages-dev", true)] {
        if dev && options.no_dev {
            continue;
        }
        let entries = lock[key]
            .as_array()
            .ok_or_else(|| format!("invalid lock field {key}"))?;
        for entry in entries {
            let name = entry["name"].as_str().ok_or("locked package has no name")?;
            let version = entry["version"]
                .as_str()
                .ok_or("locked package has no version")?;
            if !name.split_once('/').is_some_and(|(vendor, package)| {
                [vendor, package].into_iter().all(|part| {
                    !part.is_empty()
                        && part != "."
                        && part != ".."
                        && part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                })
            }) {
                return Err(format!("invalid locked package name: {name}").into());
            }
            let kind = entry["type"].as_str().unwrap_or("library");
            if !options.no_plugins && matches!(kind, "composer-plugin" | "composer-installer") {
                return Err(format!("{name} requires --no-plugins for native installation").into());
            }
            if entry.get("target-dir").is_some() || entry.get("bin").is_some() {
                return Err(format!(
                    "{name}: target directories and binaries are not yet supported"
                )
                .into());
            }
            let url = entry
                .pointer("/dist/url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if entry.pointer("/dist/type").and_then(Value::as_str) != Some("zip")
                || !["https://", "http://", "file://"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme))
            {
                return Err(
                    format!("{name}: native installation requires a ZIP distribution").into(),
                );
            }
            packages.push(Package {
                name: name.to_ascii_lowercase(),
                version: version.into(),
                url: url.into(),
                checksum: entry
                    .pointer("/dist/shasum")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                dev,
                metadata: entry
                    .as_object()
                    .expect("named package is an object")
                    .clone(),
            });
        }
    }
    packages.sort_by(|left, right| left.name.cmp(&right.name));
    if packages.windows(2).any(|pair| pair[0].name == pair[1].name) {
        return Err("duplicate locked package name".into());
    }
    Ok(packages)
}

fn installed_metadata(packages: &[Package], dev: bool) -> Value {
    let entries: Vec<_> = packages
        .iter()
        .map(|package| {
            let mut metadata = package.metadata.clone();
            metadata.entry("type").or_insert_with(|| json!("library"));
            metadata.insert("installation-source".into(), json!("dist"));
            metadata.insert("install-path".into(), json!(format!("../{}", package.name)));
            metadata
        })
        .collect();
    let dev_packages: Vec<_> = packages
        .iter()
        .filter(|package| package.dev)
        .map(|package| &package.name)
        .collect();
    json!({"packages": entries, "dev": dev, "dev-package-names": dev_packages})
}

fn install_package(package: &Package, work: &Path, vendor: &Path, secure_http: bool) -> Result<()> {
    eprintln!(
        "  - Installing {} ({}): Extracting archive",
        package.name, package.version
    );
    let path = work.join("package.zip");
    let archive = File::create(&path)?;
    let mut request = Easy::new();
    if !package.url.starts_with("file://")
        && env::var_os("COMPOSER_DISABLE_NETWORK").is_some_and(|value| value != "" && value != "0")
    {
        return Err(format!("network disabled for {}", package.name).into());
    }
    request.fail_on_error(true)?;
    request.connect_timeout(Duration::from_secs(15))?;
    request.timeout(Duration::from_secs(300))?;
    request.useragent(concat!("php-rs/", env!("CARGO_PKG_VERSION")))?;
    download(&mut request, archive, &path, &package.url, secure_http)?;
    if !package.checksum.is_empty() {
        let mut digest = Sha1::new();
        let mut file = File::open(&path)?;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        if !hex::encode(digest.finalize()).eq_ignore_ascii_case(&package.checksum) {
            return Err(format!("{}: ZIP checksum mismatch", package.name).into());
        }
    }

    let extracted = tempfile::tempdir_in(work)?;
    let output = Command::new("unzip")
        .arg("-qq")
        .arg(&path)
        .arg("-d")
        .arg(extracted.path())
        .env_remove("UNZIP")
        .env_remove("UNZIPOPT")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "{}: unzip failed: {}",
            package.name,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    let destination = vendor.join(&package.name);
    fs::create_dir_all(destination.parent().expect("package has a vendor"))?;
    let mut entries = extracted.path().read_dir()?;
    match (entries.next().transpose()?, entries.next().transpose()?) {
        (Some(entry), None) if entry.file_type()?.is_dir() => {
            fs::rename(entry.path(), destination)?
        }
        _ => {
            // TempDir uses 0700 for staging. Keep the package directory's
            // creation mode governed by the caller's umask.
            fs::create_dir(&destination)?;
            for entry in extracted.path().read_dir()? {
                let entry = entry?;
                fs::rename(entry.path(), destination.join(entry.file_name()))?;
            }
        }
    }
    Ok(())
}

fn download(
    request: &mut Easy,
    mut archive: File,
    path: &Path,
    url: &str,
    secure_http: bool,
) -> Result<()> {
    let mut url = url.to_owned();
    for redirects in 0..=10 {
        if !(url.starts_with("https://")
            || (!secure_http && url.starts_with("http://"))
            || (redirects == 0 && url.starts_with("file://")))
        {
            return Err("ZIP download blocked by the project's transport policy".into());
        }
        request.url(&url)?;
        {
            let mut transfer = request.transfer();
            transfer
                .write_function(|data| Ok(archive.write_all(data).map_or(0, |()| data.len())))?;
            transfer.perform()?;
        }
        if !(300..400).contains(&request.response_code()?) {
            return Ok(());
        }
        url = request
            .redirect_url()?
            .ok_or("ZIP redirect is missing a location")?
            .to_owned();
        archive = File::create(path)?;
    }
    Err("too many redirects downloading a locked ZIP".into())
}
