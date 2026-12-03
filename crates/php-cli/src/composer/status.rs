use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

use super::{
    Result, auth::Auth, binary, cache::Cache, download, git_source, install, path_repository,
    preference, root_package, scripts::Scripts, update,
};

#[derive(Default)]
struct Options {
    verbosity: u8,
    no_scripts: bool,
    no_cache: bool,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let arg = arg
            .to_str()
            .ok_or("Composer status argument must be UTF-8")?;
        match arg {
            "--help" | "-h" => {
                println!("Usage: php-rs composer status [-v|--verbose]");
                return Ok(ExitCode::SUCCESS);
            }
            "-v" | "--verbose" => options.verbosity = 1,
            "-vv" => options.verbosity = 2,
            "-vvv" => options.verbosity = 3,
            "--no-scripts" => options.no_scripts = true,
            "--no-cache" => options.no_cache = true,
            "-d" | "--working-dir" => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            arg if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into()
            }
            "--no-ansi" | "--no-plugins" | "--no-interaction" | "-n" => {}
            _ => return Err(format!("unsupported status argument: {arg}").into()),
        }
    }

    let root = directory.canonicalize()?;
    let manifest_path = super::manifest_path(&root);
    let source = fs::read(&manifest_path)?;
    let manifest = install::json_from_bytes(&manifest_path, &source)?;
    let manifest = root_package::enrich(&root, &manifest, None);
    if manifest["version"] == root_package::DEFAULT_VERSION
        && let Some(name) = manifest["name"].as_str()
        && name != "__root__"
        && manifest["type"] != "project"
    {
        eprintln!(
            "Composer could not detect the root package ({name}) version, defaulting to '1.0.0'. See https://getcomposer.org/root-version"
        );
    }
    let vendor = install::configured_vendor_directory(&manifest);
    let bin = binary::directory(&manifest, &root, &vendor)?;
    let mut scripts = Scripts::new(
        &manifest,
        &root,
        root.join(&vendor).join(bin),
        !options.no_scripts,
        true,
    );
    let before = scripts.dispatch("pre-status-cmd")?;
    if before != ExitCode::SUCCESS {
        return Ok(before);
    }
    let code = inspect(&root, &vendor, &source, &manifest, &options)?;
    let after = scripts.dispatch("post-status-cmd")?;
    Ok(if after == ExitCode::SUCCESS {
        code
    } else {
        after
    })
}

struct Entry<'a> {
    data: &'a Value,
    name: String,
    path: PathBuf,
}

fn inspect(
    root: &Path,
    vendor: &Path,
    source: &[u8],
    manifest: &Value,
    options: &Options,
) -> Result<ExitCode> {
    let inventory = update::read_optional(&root.join(vendor).join("composer/installed.json"))?
        .map(|bytes| serde_json::from_slice::<Value>(&bytes))
        .transpose()?
        .unwrap_or(Value::Null);
    let mut entries = Vec::new();
    let mut names = HashSet::new();
    for data in inventory
        .as_array()
        .or_else(|| inventory["packages"].as_array())
        .into_iter()
        .flatten()
    {
        if data["type"] == "metapackage" {
            continue;
        }
        let name = data["name"]
            .as_str()
            .ok_or("installed package has no name")?
            .to_ascii_lowercase();
        if !install::valid_package_name(&name) || !names.insert(name.clone()) {
            return Err(format!("invalid or duplicate installed package name: {name}").into());
        }
        let path = if let Some(recorded) = data["install-path"].as_str() {
            let abs = root.join(vendor).join("composer").join(recorded);
            let mut normalized = PathBuf::new();
            for component in abs.components() {
                match component {
                    std::path::Component::ParentDir => {
                        normalized.pop();
                    }
                    std::path::Component::CurDir => {}
                    part => normalized.push(part),
                }
            }
            normalized
        } else {
            let relative = install::package_install_path(&name, &data["target-dir"])?;
            root.join(vendor).join(relative)
        };
        entries.push(Entry { data, name, path });
    }

    let zips: Vec<_> = entries
        .iter()
        .filter(|entry| {
            entry.data["installation-source"] == "dist"
                && install::archive_dist(&entry.data["dist"])
        })
        .map(|entry| entry.data)
        .collect();
    let secure = manifest["config"]["secure-http"] != false;
    let offline = env::var_os("COMPOSER_DISABLE_NETWORK")
        .is_some_and(|value| !value.is_empty() && value != "0");
    let comparison = tempfile::tempdir()?;
    let baseline = comparison.path().join("vendor");
    let failed = if zips.is_empty() {
        HashMap::new()
    } else {
        let preference =
            preference::Preferences::new(root, source, manifest, Some(preference::Mode::Dist))?;
        let mut construction = install::Options::default();
        construction.dry_run = true;
        let packages = install::locked_packages(
            &json!({"packages": zips, "packages-dev": []}),
            &construction,
            &preference,
        )?;
        let packages: Vec<_> = packages.iter().collect();
        let cache = (!options.no_cache)
            .then(|| Cache::from_config(root, manifest))
            .flatten();
        let auth = Auth::load(root, manifest)?;
        prepare_zips(
            &packages,
            comparison.path(),
            &baseline,
            secure,
            &auth,
            cache.as_ref(),
        )?
    };

    let mut changed = Vec::new();
    let mut unpushed = Vec::new();
    let mut versions = Vec::new();
    for entry in entries {
        let data = entry.data;
        let destination = &entry.path;
        let symbolic =
            fs::symlink_metadata(destination).is_ok_and(|metadata| metadata.is_symlink());
        let mut changes = symbolic.then(|| format!("{} is a symbolic link.", entry.path.display()));
        let mut compare_from = None;
        let mut check_version = false;
        match (
            data["installation-source"].as_str(),
            data["source"]["type"].as_str(),
            data["dist"]["type"].as_str(),
        ) {
            (Some("source"), Some("git"), _) => {
                if destination.join(".git").is_dir() {
                    if let Some(output) = git_output(
                        destination,
                        &["status", "--porcelain", "--untracked-files=no"],
                        offline,
                        secure,
                    )?
                    .filter(|output| !output.is_empty())
                    {
                        changes = Some(output);
                    }
                    let refs =
                        git_output(destination, &["show-ref", "--head", "-d"], offline, secure)?
                            .unwrap_or_default();
                    if let Some(output) = unpushed_changes(destination, &refs, offline, secure)? {
                        unpushed.push((entry.path.clone(), output));
                    }
                    check_version = head(&refs)
                        .is_some_and(|commit| Some(commit) != data["source"]["reference"].as_str());
                }
            }
            (Some("dist"), _, Some("zip" | "tar" | "gzip" | "xz" | "phar" | "file" | "rar")) => {
                if let Some(error) = failed.get(&entry.name) {
                    changes = Some(format!("Failed to detect changes: {error}"));
                } else {
                    compare_from = Some(baseline.join(entry.path.strip_prefix(root.join(vendor))?));
                }
            }
            (Some("dist"), _, Some("path")) => {
                check_version = true;
                if !symbolic {
                    let path = data["dist"]["url"]
                        .as_str()
                        .ok_or("path package has no URL")?;
                    let source = root.join(path).canonicalize()?;
                    let mirror = baseline.join(entry.path.strip_prefix(root.join(vendor))?);
                    fs::create_dir_all(mirror.parent().expect("package vendor directory"))?;
                    path_repository::mirror_package(&source, &mirror)?;
                    compare_from = Some(mirror);
                }
            }
            _ => {
                return Err(format!(
                    "{}: status requires an installed Git, ZIP or path package",
                    entry.name
                )
                .into());
            }
        }
        if let Some(compare) = compare_from
            && let Some(difference) = compare_files(&compare, destination)?
        {
            changes = Some(difference);
        }
        if let Some(changes) = changes {
            changed.push((entry.path.clone(), changes));
        }
        if check_version {
            let source = data["installation-source"]
                .as_str()
                .expect("known installation source");
            if let Some(previous) = data[source]["reference"]
                .as_str()
                .filter(|reference| !reference.is_empty())
                && let Some((current, commit)) = root_package::guess_git(destination, data)
                && previous != commit
                && previous != current
            {
                let version = data["version"]
                    .as_str()
                    .filter(|version| !version.is_empty())
                    .unwrap_or(previous);
                let display = if options.verbosity >= 2 {
                    format!("From {version} ({previous}) to {current} ({commit})")
                } else {
                    format!("From {version} to {current}")
                };
                versions.push((entry.path, display));
            }
        }
    }
    let code = u8::from(!changed.is_empty())
        + 2 * u8::from(!unpushed.is_empty())
        + 4 * u8::from(!versions.is_empty());
    if code == 0 {
        eprintln!("No local changes");
    } else {
        report(
            &changed,
            "You have changes in the following dependencies:",
            options.verbosity,
        );
        report(
            &unpushed,
            "You have unpushed changes on the current branch in the following dependencies:",
            options.verbosity,
        );
        report(
            &versions,
            "You have version variations in the following dependencies:",
            options.verbosity,
        );
        if options.verbosity == 0 {
            eprintln!("Use --verbose (-v) to see a list of files");
        }
    }
    Ok(ExitCode::from(code))
}

fn prepare_zips(
    packages: &[&install::Package],
    work: &Path,
    vendor: &Path,
    secure: bool,
    auth: &Auth,
    cache: Option<&Cache>,
) -> Result<HashMap<String, String>> {
    let mut failures = HashMap::new();
    if let Err(error) = download::prepare_comparison(packages, work, vendor, secure, auth, cache) {
        if let [package] = packages {
            failures.insert(package.name.clone(), error.to_string());
        } else {
            // Keep completed packages from the parallel batch. Isolate failures
            // so the status command can report each affected dependency.
            for package in packages {
                if vendor.join(&package.install_path).is_dir() {
                    continue;
                }
                let retry = tempfile::tempdir_in(work)?;
                if let Err(error) = download::prepare_comparison(
                    &[*package],
                    retry.path(),
                    vendor,
                    secure,
                    auth,
                    cache,
                ) {
                    failures.insert(package.name.clone(), error.to_string());
                }
            }
        }
    }
    Ok(failures)
}

fn git_output(path: &Path, args: &[&str], offline: bool, secure: bool) -> Result<Option<String>> {
    let output = git_source::git(offline, secure)
        .current_dir(path)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .output()?;
    if output.status.success() {
        return Ok(Some(String::from_utf8_lossy(&output.stdout).trim().into()));
    }
    if args == ["show-ref", "--head", "-d"]
        && output.status.code() == Some(1)
        && output.stderr.is_empty()
    {
        return Ok(None);
    }
    Err(format!(
        "Failed to execute git {}\n\n{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim_end()
    )
    .into())
}

fn refs(output: &str) -> impl Iterator<Item = (&str, &str)> {
    output.lines().filter_map(|line| line.split_once(' '))
}

fn head(output: &str) -> Option<&str> {
    refs(output).find_map(|(commit, name)| (name == "HEAD").then_some(commit))
}

fn unpushed_changes(
    path: &Path,
    output: &str,
    offline: bool,
    secure: bool,
) -> Result<Option<String>> {
    let Some(commit) = head(output) else {
        return Ok(None);
    };
    let branches: Vec<_> = refs(output)
        .filter(|(reference, _)| *reference == commit)
        .filter_map(|(_, name)| name.strip_prefix("refs/heads/"))
        .collect();
    if branches.is_empty() {
        return Ok(None);
    }
    let first = compare_remote_branches(path, output, &branches, offline, secure)?;
    if first.is_none() {
        return Ok(None);
    }
    let _ = git_source::git(offline, secure)
        .current_dir(path)
        .args(["fetch", "--all"])
        .output();
    let updated =
        git_output(path, &["show-ref", "--head", "-d"], offline, secure)?.unwrap_or_default();
    compare_remote_branches(path, &updated, &branches, offline, secure)
}

fn compare_remote_branches(
    path: &Path,
    output: &str,
    branches: &[&str],
    offline: bool,
    secure: bool,
) -> Result<Option<String>> {
    for branch in branches {
        let remote_refs = refs(output).filter_map(|(_, name)| {
            let (_, remote_branch) = name.strip_prefix("refs/remotes/")?.split_once('/')?;
            (remote_branch == *branch).then_some(name)
        });
        let mut shortest: Option<String> = None;
        for remote in remote_refs {
            let range = format!("{remote}...refs/heads/{branch}");
            let changed = git_output(
                path,
                &["diff", "--name-status", &range, "--"],
                offline,
                secure,
            )?
            .unwrap_or_default();
            if shortest
                .as_ref()
                .is_none_or(|previous| changed.len() < previous.len())
            {
                shortest = Some(changed);
            }
        }
        if shortest.is_some() {
            return Ok(shortest.filter(|text| !text.is_empty()));
        }
    }
    Ok(Some(format!(
        "Branch {} could not be found on any remote and appears to be unpushed",
        branches[0]
    )))
}

enum FileEntry {
    Regular(u64),
    Symlink(PathBuf),
}

type FileTree = IndexMap<PathBuf, IndexMap<OsString, FileEntry>>;

fn read_tree(root: &Path, directory: &Path, tree: &mut FileTree) -> io::Result<()> {
    let entries = match fs::read_dir(root.join(directory)) {
        Ok(entries) => entries,
        Err(error) if directory == Path::new(".") && error.kind() == io::ErrorKind::NotFound => {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let file = if kind.is_symlink() {
            FileEntry::Symlink(fs::read_link(entry.path())?)
        } else if kind.is_dir() {
            read_tree(root, &directory.join(name), tree)?;
            continue;
        } else if kind.is_file() {
            let size = entry.metadata()?.len();
            if size == 0 {
                continue;
            }
            FileEntry::Regular(size)
        } else {
            continue;
        };
        tree.entry(directory.into()).or_default().insert(name, file);
    }
    Ok(())
}

fn compare_files(source: &Path, installed: &Path) -> Result<Option<String>> {
    let mut original = FileTree::new();
    let mut actual = FileTree::new();
    read_tree(source, Path::new("."), &mut original)?;
    read_tree(installed, Path::new("."), &mut actual)?;
    let mut changed = IndexMap::<&str, Vec<String>>::new();
    for (directory, files) in &original {
        for (name, baseline) in files {
            let local = actual.get(directory).and_then(|files| files.get(name));
            let relative = directory.join(name);
            let section = match (baseline, local) {
                (_, None) => "removed",
                (FileEntry::Regular(length), Some(FileEntry::Regular(size)))
                    if length == size
                        && same_file(
                            &source.join(&relative),
                            &installed.join(&relative),
                            *length,
                        )? =>
                {
                    continue;
                }
                (FileEntry::Symlink(left), Some(FileEntry::Symlink(right))) if left == right => {
                    continue;
                }
                _ => "changed",
            };
            changed
                .entry(section)
                .or_default()
                .push(relative.to_string_lossy().into());
        }
    }
    for (directory, files) in &actual {
        for name in files.keys() {
            if !original
                .get(directory)
                .is_some_and(|files| files.contains_key(name))
            {
                changed
                    .entry("added")
                    .or_default()
                    .push(directory.join(name).to_string_lossy().into());
            }
        }
    }
    Ok((!changed.is_empty()).then(|| {
        changed
            .into_values()
            .flatten()
            .collect::<Vec<_>>()
            .join("\r\n\r\n")
    }))
}

fn same_file(left: &Path, right: &Path, mut length: u64) -> io::Result<bool> {
    let (mut left, mut right) = (File::open(left)?, File::open(right)?);
    let (mut a, mut b) = ([0; 16 * 1024], [0; 16 * 1024]);
    while length > 0 {
        let count = length.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..count])?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        length -= count as u64;
    }
    Ok(true)
}

fn report(entries: &[(PathBuf, String)], heading: &str, verbosity: u8) {
    static CONTROLS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\].*?(?:\x1b\\|\x07)|\x1b.|[\x01-\x09\x0b\x0c\x0e-\x1a]",
        )
        .expect("status console control characters")
    });
    if !entries.is_empty() {
        eprintln!("{heading}");
    }
    for (path, changes) in entries {
        if verbosity == 0 {
            println!("{}", path.display());
        } else {
            println!("{}:", path.display());
            for line in changes.split('\n') {
                let line = line.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\0');
                println!("    {}", CONTROLS.replace_all(line, ""));
            }
        }
    }
}
