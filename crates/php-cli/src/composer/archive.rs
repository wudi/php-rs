use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use fancy_regex::Regex;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use super::{
    Result, advisory::Policy, auth::Auth, binary, cache::Cache, constraint::Constraint, download,
    install, lockfile::Json, path_repository, preference, relative_path, repository,
    repository_config, root_package, scripts::Scripts, update, version,
};

const FORMATS: &[&str] = &["tar", "tar.gz", "tar.bz2", "zip"];

#[derive(Default)]
struct Options {
    format: Option<String>,
    directory: Option<PathBuf>,
    filename: Option<String>,
    ignore_filters: bool,
    no_scripts: bool,
    no_cache: bool,
    parameters: Vec<String>,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut cwd = PathBuf::from(".");
    let mut options = Options::default();
    let mut positional = false;
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer archive arguments must be UTF-8")?;
        if positional {
            options.parameters.push(arg);
            continue;
        }
        let (key, attached) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        let mut value = || -> Result<String> {
            if let Some(attached) = attached {
                return Ok(attached.to_owned());
            }
            args.next()
                .ok_or_else(|| format!("missing value for {key}"))?
                .into_string()
                .map_err(|_| format!("{key} expects UTF-8").into())
        };
        match key {
            "--" => positional = true,
            "--help" | "-h" => {
                println!(
                    "Usage: php-rs composer archive [--format tar|tar.gz|tar.bz2|zip] [--dir DIR] [--file FILE] [--ignore-filters] [package [version]]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "--format" | "-f" => options.format = Some(value()?),
            "--dir" => options.directory = Some(value()?.into()),
            "--file" => options.filename = Some(value()?),
            "-d" | "--working-dir" => cwd = value()?.into(),
            "--ignore-filters" => options.ignore_filters = true,
            "--no-scripts" => options.no_scripts = true,
            "--no-cache" => options.no_cache = true,
            "--no-plugins" | "--no-interaction" | "-n" | "--no-ansi" => {}
            _ if key.starts_with('-') => {
                return Err(format!("unsupported archive option: {arg}").into());
            }
            _ => options.parameters.push(arg),
        }
    }
    if options.parameters.len() > 2 {
        return Err("archive expects a package and an optional version".into());
    }
    archive(&cwd.canonicalize()?, options)
}

fn archive(root: &Path, options: Options) -> Result<ExitCode> {
    let manifest_path = super::manifest_path(root);
    let bytes = update::read_optional(&manifest_path)?;
    if bytes.is_none() && options.parameters.is_empty() {
        return Err("archive requires a composer.json file or a package name".into());
    }
    let has_manifest = bytes.is_some();
    let bytes = bytes.as_deref().unwrap_or(b"{}");
    let manifest = install::json_from_bytes(&manifest_path, bytes)?;
    let manifest = root_package::enrich(root, &manifest, None);
    if manifest["version"] == root_package::DEFAULT_VERSION
        && let Some(name) = manifest["name"].as_str()
        && name != "__root__"
        && manifest["type"] != "project"
    {
        eprintln!(
            "Composer could not detect the root package ({name}) version, defaulting to '1.0.0'. See https://getcomposer.org/root-version"
        );
    }
    let global = repository_config::global(root)?;
    let setting = |name: &str| {
        manifest["config"][name].as_str().or_else(|| {
            match global.as_ref()?.get("config")?.get(name)? {
                Json::Text(value) => Some(value.as_str()),
                _ => None,
            }
        })
    };
    let format = options
        .format
        .as_deref()
        .or_else(|| setting("archive-format"))
        .unwrap_or("tar");
    if !FORMATS.contains(&format) {
        return Err(format!("No archiver found to support {format} format").into());
    }
    let target = options
        .directory
        .as_deref()
        .or_else(|| setting("archive-dir").map(Path::new))
        .unwrap_or(Path::new("."));
    let vendor = install::configured_vendor_directory(&manifest);
    let bin =
        binary::configured_directory(&manifest, &vendor).unwrap_or_else(|| vendor.join("bin"));
    let mut scripts = Scripts::new(
        &manifest,
        root,
        root.join(bin),
        has_manifest && !options.no_scripts,
        true,
    );
    let before = scripts.dispatch("pre-archive-cmd")?;
    if before != ExitCode::SUCCESS {
        return Ok(before);
    }

    let staged;
    let selected;
    let source;
    let metadata;
    if let Some(name) = options.parameters.first() {
        let Some(package) = select_package(
            root,
            &vendor,
            bytes,
            &manifest,
            name,
            options.parameters.get(1).map(String::as_str),
            options.no_cache,
            has_manifest,
        )?
        else {
            return Ok(ExitCode::FAILURE);
        };
        selected = package;
        eprintln!("Creating the archive into \"{}\".", target.display());
        staged = tempfile::tempdir()?;
        source = materialize(
            root,
            bytes,
            &manifest,
            &selected,
            staged.path(),
            options.no_cache,
        )?
        .canonicalize()?;
        let path = source.join("composer.json");
        let fields = if path.is_file() {
            install::read_json(&path)?
        } else {
            Value::Null
        };
        let mut settings = selected["archive"].clone();
        for key in ["name", "exclude"] {
            if !fields["archive"][key].is_null() {
                settings[key] = fields["archive"][key].clone();
            }
        }
        metadata = settings;
    } else {
        eprintln!("Creating the archive into \"{}\".", target.display());
        selected = manifest.as_ref().clone();
        metadata = selected["archive"].clone();
        source = root.to_owned();
    }

    let (base, stem) = if let Some(filename) = options.filename {
        (filename.clone(), filename)
    } else {
        filename(&selected, &metadata)
    };
    let filename = PathBuf::from(format!("{stem}.{format}"));
    if !filename
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("archive filename must be relative to the output directory".into());
    }
    let target = root.join(target).join(filename);
    let parent = target.parent().ok_or("missing archive output directory")?;
    fs::create_dir_all(parent)?;
    let destination = parent
        .canonicalize()?
        .join(target.file_name().expect("archive filename"));
    let mut excludes = Excludes::default();
    if !options.ignore_filters {
        for pattern in path_repository::export_ignores(&source)? {
            excludes.add(&pattern);
        }
        let pattern = if base == stem {
            base
        } else {
            format!("{base}-*")
        };
        for format in FORMATS {
            excludes.add(&format!("{pattern}.{format}"));
        }
        for rule in metadata["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            excludes.add(rule);
        }
    }
    let mut entries = Vec::new();
    collect(&source, &source, &destination, &excludes, &mut entries)?;
    entries.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.relative.cmp(&right.relative))
    });
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(fs::Permissions::from_mode(0o666));
    let mut output = builder.tempfile_in(parent)?;
    match format {
        #[cfg(not(feature = "ext-zip"))]
        "zip" => return Err("ZIP archive creation requires the zip extension".into()),
        #[cfg(feature = "ext-zip")]
        "zip" => php_engine::builtins::zip::write_archive(
            output.path(),
            entries.iter().map(|entry| {
                (
                    entry.relative.as_path(),
                    (!entry.directory).then_some((entry.source.as_path(), entry.mode)),
                )
            }),
        )?,
        "tar" => write_tar(output.as_file_mut(), &entries)?,
        "tar.gz" => {
            let mut encoder = GzEncoder::new(output.as_file_mut(), Compression::default());
            write_tar(&mut encoder, &entries)?;
            encoder.finish()?;
        }
        "tar.bz2" => write_bzip(output.reopen()?, &entries)?,
        _ => unreachable!(),
    }
    output.persist(&destination)?;
    let short = relative_path(root, &destination);
    let displayed = if short.as_os_str().len() < destination.as_os_str().len() {
        &short
    } else {
        &destination
    };
    eprint!("Created: ");
    println!("{}", displayed.display());
    scripts.dispatch("post-archive-cmd")
}

fn filename(package: &Value, settings: &Value) -> (String, String) {
    let package = package.as_object().expect("archive package metadata");
    let field = |key: &str| package.get(key).unwrap_or(&Value::Null);
    let base = settings["name"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            field("name")
                .as_str()
                .unwrap_or("__root__")
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                        c
                    } else {
                        '-'
                    }
                })
                .collect()
        })
        .replace('/', "-");
    let mut parts = vec![base.clone()];
    let reference = field("dist")["reference"].as_str();
    if let Some(reference) = reference.filter(|reference| {
        reference.len() == 40
            && reference
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }) {
        parts.push(reference.into());
        if let Some(kind) = field("dist")["type"].as_str() {
            parts.push(kind.into());
        }
    } else {
        if let Some(version) = field("version").as_str() {
            let pretty = if version == root_package::DEFAULT_VERSION {
                "1.0.0"
            } else {
                version
            };
            parts.push(pretty.replace('/', "-"));
        }
        if let Some(reference) = reference {
            parts.push(reference.replace('/', "-"));
        }
    }
    if let Some(reference) = field("source")["reference"].as_str() {
        parts.push(hex::encode(Sha1::digest(reference.as_bytes()))[..6].into());
    }
    (base, parts.join("-"))
}

#[allow(
    clippy::too_many_arguments,
    reason = "Package selection takes explicit request and repository inputs"
)]
fn select_package(
    root: &Path,
    vendor: &Path,
    bytes: &[u8],
    manifest: &Value,
    name: &str,
    requested: Option<&str>,
    no_cache: bool,
    has_manifest: bool,
) -> Result<Option<Value>> {
    eprintln!("Searching for the specified package.");
    let name = name.to_ascii_lowercase();
    if !install::valid_package_name(&name) {
        return Err(format!("invalid package name: {name}").into());
    }
    let minimum = manifest["minimum-stability"]
        .as_str()
        .and_then(update::stability_name)
        .unwrap_or_default();
    let (range, minimum) = match requested.and_then(|range| range.rsplit_once('@')) {
        Some((range, flag)) if update::stability_name(flag).is_some() => {
            (range, update::stability_name(flag).unwrap())
        }
        _ => (requested.unwrap_or("*"), minimum),
    };
    let range = Constraint::parse(if range.is_empty() { "*" } else { range })
        .ok_or("invalid archive version constraint")?;
    let inventory: Value =
        update::read_optional(&root.join(vendor).join("composer/installed.json"))?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()?
            .unwrap_or_default();
    let accepts = |package: &Value| {
        package["name"]
            .as_str()
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(&name))
            && package["version"]
                .as_str()
                .and_then(version::normalize)
                .is_some_and(|version| {
                    update::version_stability(&version) <= minimum
                        && range.intersects(&Constraint::exact(version))
                })
    };
    let installed = inventory
        .as_array()
        .or_else(|| inventory["packages"].as_array())
        .into_iter()
        .flatten()
        .find(|package| accepts(package) && root.join(vendor).join(&name).exists());
    if let Some(installed) = installed {
        eprintln!("Found an exact match {}.", pretty(installed));
        return Ok(Some(installed.clone()));
    }
    if !has_manifest
        && repository_config::global(root)?
            .and_then(|config| config.get("repositories").cloned())
            .is_none()
    {
        eprintln!(
            "No composer.json found in the current directory, searching packages from packagist.org"
        );
    }
    let names = [name.as_str()];
    let policy = Policy::new(manifest, true);
    let (repositories, _) = repository::load(
        root,
        bytes,
        manifest,
        no_cache,
        minimum,
        &BTreeMap::new(),
        repository::Selection::Latest(&names),
        &policy,
    )?;
    let mut candidates = Vec::new();
    for repo in repositories {
        if !repo.admits(&name) {
            continue;
        }
        let found = repo
            .packages
            .iter()
            .any(|package| package["name"].as_str() == Some(name.as_str()));
        candidates.extend(repo.packages.into_iter().filter(|package| accepts(package)));
        if found && repo.canonical {
            break;
        }
    }
    let compare = |package: &Value| {
        package["version"]
            .as_str()
            .and_then(version::normalize)
            .expect("valid matching version")
    };
    let selected = candidates.iter().max_by(|a, b| {
        php_engine::builtins::funcs::version_cmp(compare(a).as_bytes(), compare(b).as_bytes())
            .cmp(&0)
    });
    let Some(selected) = selected else {
        eprintln!("Could not find a package matching {name}.");
        return Ok(None);
    };
    if candidates.len() > 1 {
        eprintln!("Found multiple matches, selected {}.", pretty(selected));
        eprintln!(
            "Alternatives were {}.",
            candidates
                .iter()
                .map(|package| pretty(package))
                .collect::<Vec<_>>()
                .join(", ")
        );
        eprintln!("Please use a more specific constraint to pick a different package.");
    } else {
        eprintln!("Found an exact match {}.", pretty(selected));
    }
    Ok(Some(selected.as_ref().clone()))
}

fn pretty(package: &Value) -> String {
    let name = package["name"].as_str().unwrap_or_default();
    format!(
        "{name} {}",
        super::show::full_version_for(package, package["version"].as_str().unwrap_or_default())
    )
}

fn materialize(
    root: &Path,
    bytes: &[u8],
    manifest: &Value,
    entry: &Value,
    workspace: &Path,
    no_cache: bool,
) -> Result<PathBuf> {
    let preferences = preference::Preferences::new(root, bytes, manifest, None)?;
    let packages = install::locked_packages(
        &json!({"packages":[entry], "packages-dev":[]}),
        &install::Options::default(),
        &preferences,
    )?;
    let package = packages.first().ok_or("no archive package selected")?;
    if package.is_metapackage() {
        return Err("metapackages have no archive contents".into());
    }
    let stage = workspace.join("files");
    let path = stage.join(&package.install_path);
    fs::create_dir_all(path.parent().expect("package name with vendor"))?;
    if package.is_path_dist() {
        path_repository::mirror_package(&root.join(&package.url).canonicalize()?, &path)?;
    } else {
        let auth = Auth::load(root, manifest)?;
        let cache = (!no_cache)
            .then(|| Cache::from_config(root, manifest))
            .flatten();
        download::install(
            &[package],
            workspace,
            Some(&stage),
            manifest["config"]["secure-http"] != false,
            &auth,
            cache.as_ref(),
            None,
        )?;
    }
    Ok(path)
}

#[derive(Default)]
struct Excludes {
    rules: Vec<(Regex, bool)>,
}

impl Excludes {
    fn add(&mut self, rule: &str) {
        let rule = rule.trim();
        if rule.is_empty() || rule.starts_with('#') {
            return;
        }
        let negate = rule.starts_with('!');
        let rule = rule.trim_start_matches('!');
        let anchor = match rule.find('/') {
            Some(0) => "^/",
            None => "/",
            Some(index) if index + 1 == rule.len() => "/",
            _ => "",
        };
        let mut expression = anchor.to_owned();
        glob_expression(rule.trim_matches('/'), &mut expression);
        expression.push_str("(?=$|/)");
        if let Ok(pattern) = Regex::new(&expression) {
            self.rules.push((pattern, !negate));
        }
    }

    fn matches(&self, relative: &Path) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        let path = format!("/{}", relative.display());
        self.rules
            .iter()
            .rev()
            .find_map(|(regex, exclude)| regex.is_match(&path).unwrap_or(false).then_some(*exclude))
            .unwrap_or(false)
    }
}

fn glob_expression(rule: &str, expression: &mut String) {
    let mut chars = rule.chars().peekable();
    let mut first_byte = true;
    let mut escaped = false;
    let mut alternatives = 0;
    while let Some(ch) = chars.next() {
        if first_byte && ch != '.' {
            expression.push_str("(?=[^.])");
        }
        first_byte = ch == '/';
        if ch == '/' {
            let mut suffix = chars.clone();
            if suffix.next() == Some('*') && suffix.next() == Some('*') {
                match suffix.peek() {
                    Some('/') => {
                        suffix.next();
                        chars = suffix;
                        expression.push_str("/(?:(?=[^.])[^/]+/)*");
                        continue;
                    }
                    None => {
                        expression.push_str("/(?:(?=[^.])[^/]+/?)*");
                        break;
                    }
                    _ => {}
                }
            }
        }
        match ch {
            '*' if !escaped => expression.push_str("[^/]*"),
            '?' if !escaped => expression.push_str("[^/]"),
            '{' if !escaped => {
                alternatives += 1;
                expression.push_str("(?:");
            }
            '}' if !escaped && alternatives > 0 => {
                alternatives -= 1;
                expression.push(')');
            }
            ',' if !escaped && alternatives > 0 => expression.push('|'),
            '\\' if !escaped => {
                escaped = true;
                continue;
            }
            '.' | '(' | ')' | '|' | '+' | '^' | '$' | '*' | '?' | '{' | '\\' => {
                expression.push('\\');
                expression.push(ch);
            }
            _ => expression.push(ch),
        }
        escaped = false;
    }
}

struct Entry {
    relative: PathBuf,
    source: PathBuf,
    directory: bool,
    symlink: bool,
    mode: u32,
}

fn collect(
    root: &Path,
    directory: &Path,
    output: &Path,
    excludes: &Excludes,
    entries: &mut Vec<Entry>,
) -> Result<bool> {
    let mut children = fs::read_dir(directory)?.peekable();
    let empty = children.peek().is_none();
    for child in children {
        let child = child?;
        if path_repository::vcs_metadata(&child.file_name()) {
            continue;
        }
        let path = child.path();
        if path == output {
            continue;
        }
        let kind = child.file_type()?;
        let symlink = kind.is_symlink();
        let source = if symlink {
            match path.canonicalize() {
                Ok(target) if target.starts_with(root) && target != output => target,
                _ => continue,
            }
        } else {
            path.clone()
        };
        let metadata = fs::metadata(&source)?;
        let is_directory = metadata.is_dir();
        let include_directory = if kind.is_dir() {
            collect(root, &path, output, excludes, entries)?
        } else if is_directory {
            fs::read_dir(&source)?.next().transpose()?.is_none()
        } else {
            false
        };
        if !metadata.is_file() && !is_directory {
            continue;
        }
        let relative = path.strip_prefix(root)?;
        if excludes.matches(source.strip_prefix(root)?) {
            continue;
        }
        if is_directory && !include_directory {
            continue;
        }
        #[cfg(unix)]
        let mode = metadata.mode();
        #[cfg(not(unix))]
        let mode = if is_directory { 0o755 } else { 0o644 };
        entries.push(Entry {
            relative: relative.to_owned(),
            source,
            directory: is_directory,
            symlink,
            mode,
        });
    }
    Ok(empty)
}

fn write_tar(output: &mut impl Write, entries: &[Entry]) -> io::Result<()> {
    if entries.iter().all(|entry| entry.symlink) {
        return output.write_all(&[0; 10240]);
    }
    let mut tar = tar::Builder::new(output);
    for entry in entries.iter().filter(|entry| !entry.symlink) {
        let mut header = tar::Header::new_ustar();
        header.set_uid(0);
        header.set_gid(0);
        if entry.directory {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_mode(0o777);
            header.set_mtime(0);
            header.set_size(0);
            tar.append_data(&mut header, &entry.relative, io::empty())?;
        } else {
            let file = File::open(&entry.source)?;
            let metadata = file.metadata()?;
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mode(entry.mode & 0o7777);
            header.set_mtime(metadata.mtime().max(0) as u64);
            header.set_size(metadata.len());
            tar.append_data(&mut header, &entry.relative, file)?;
        }
    }
    tar.finish()
}

fn write_bzip(file: File, entries: &[Entry]) -> Result<()> {
    let mut child = Command::new("bzip2")
        .arg("-c")
        .env_remove("BZIP2")
        .env_remove("BZIP")
        .stdin(Stdio::piped())
        .stdout(file)
        .spawn()?;
    let result = write_tar(&mut child.stdin.take().expect("piped bzip2 input"), entries);
    let status = child.wait()?;
    result?;
    if !status.success() {
        return Err(format!("bzip2 failed ({status})").into());
    }
    Ok(())
}
