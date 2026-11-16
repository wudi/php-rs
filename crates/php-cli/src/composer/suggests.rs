use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use super::{Result, install, lockfile::Json, platform_install, root_package, update, version};

#[derive(Default)]
struct Options {
    all: bool,
    no_dev: bool,
    by_package: bool,
    by_suggestion: bool,
    list: bool,
    filter: Vec<String>,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut options = Options::default();
    let mut directory = PathBuf::from(".");
    let mut positional = false;
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer suggests argument must be UTF-8")?;
        if positional {
            options.filter.push(arg);
            continue;
        }
        match arg.as_str() {
            "--" => positional = true,
            "-h" | "--help" => {
                println!(
                    "Usage: php-rs composer suggests [--all] [--list] [--by-package] [--by-suggestion] [--no-dev] [<packages>...]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "-a" | "--all" => options.all = true,
            "--no-dev" => options.no_dev = true,
            "--by-package" => options.by_package = true,
            "--by-suggestion" => options.by_suggestion = true,
            "--list" => options.list = true,
            "-d" | "--working-dir" => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            "--no-ansi" | "--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" => {}
            arg if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into()
            }
            arg if arg.starts_with('-') => {
                return Err(format!("unsupported suggests argument: {arg}").into());
            }
            _ => options.filter.push(arg),
        }
    }
    report(directory.canonicalize()?, options)
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Package {
    name: String,
    version: String,
    suggest: Option<Json>,
    provide: Value,
    replace: Value,
    extra: Value,
    default_branch: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Snapshot {
    packages: Option<Vec<Package>>,
    packages_dev: Option<Vec<Package>>,
    platform_overrides: Value,
    aliases: Vec<Alias>,
}

#[derive(Deserialize)]
struct Alias {
    package: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Inventory {
    Current { packages: Vec<Package> },
    Legacy(Vec<Package>),
}

fn report(directory: PathBuf, options: Options) -> Result<ExitCode> {
    let manifest_path = super::manifest_path(&directory);
    let manifest_bytes = fs::read(&manifest_path)?;
    let manifest = install::json_from_bytes(&manifest_path, &manifest_bytes)?;
    let root = root_package::enrich(&directory, &manifest, None);
    let mut root_package: Package = serde_json::from_slice(&manifest_bytes)?;
    if root_package.name.is_empty() {
        root_package.name = "__root__".into();
    }
    root_package.version = match root["version"].as_str() {
        Some(root_package::DEFAULT_VERSION) => {
            let name = &root_package.name;
            if name != "__root__" && root["type"] != "project" {
                eprintln!(
                    "Composer could not detect the root package ({name}) version, defaulting to '1.0.0'. See https://getcomposer.org/root-version"
                );
            }
            "1.0.0".into()
        }
        Some(version) => version.into(),
        None => return Err("invalid root version".into()),
    };
    let lock_path = super::lockfile::path_for_manifest(&manifest_path);
    let lock: Snapshot = if root["config"]["lock"] != false {
        read_optional_json(&lock_path)?.unwrap_or_default()
    } else {
        if lock_path.is_file() {
            eprintln!(
                "./composer.lock is present but ignored as the \"lock\" config option is disabled."
            );
        }
        Snapshot::default()
    };
    let locked = lock.packages.is_some();
    let local = if !locked {
        let path = directory.join(install::configured_vendor_directory(&root));
        match read_optional_json(&path.join("composer/installed.json"))? {
            Some(Inventory::Current { packages } | Inventory::Legacy(packages)) => packages,
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };
    if locked && !options.no_dev && lock.packages_dev.is_none() {
        return Err("The lock file does not contain require-dev information, run install with the --no-dev option or delete it and run composer update to generate a new lock file.".into());
    }
    let packages = lock.packages.as_deref().unwrap_or(&local);
    let dev = lock.packages_dev.as_deref().unwrap_or_default();
    let selected_dev = if options.no_dev { &[] } else { dev };
    let all_packages = || {
        std::iter::once(&root_package)
            .chain(packages)
            .chain(selected_dev)
    };

    let platform = platform_install::show_packages(if locked {
        &lock.platform_overrides
    } else {
        &root["config"]["platform"]
    })?;
    let mut installed = HashSet::new();
    let mut providers = Providers::new();
    for package in all_packages() {
        let name = package.name.to_ascii_lowercase();
        installed.insert(name.clone());
        for provided in [&package.provide, &package.replace]
            .into_iter()
            .filter_map(Value::as_object)
            .flat_map(|links| links.keys())
        {
            add_provider(&mut providers, provided.to_ascii_lowercase(), &name);
        }
        add_provider(&mut providers, name.clone(), &name);
    }
    for package in platform
        .iter()
        .filter(|package| package["_disabled"] != true)
    {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        installed.insert(name.clone());
        for provided in link_names(package, &["provide", "replace"]) {
            add_provider(&mut providers, provided, &name);
        }
        add_provider(&mut providers, name.clone(), &name);
    }

    let filter: HashSet<_> = options
        .filter
        .iter()
        .map(|arg| arg.to_ascii_lowercase())
        .collect();
    let mut missing = Vec::new();
    let mut excluded = Vec::new();
    for arg in &options.filter {
        if installed.contains(&arg.to_ascii_lowercase()) {
            continue;
        }
        if options.no_dev
            && dev
                .iter()
                .any(|package| package.name.eq_ignore_ascii_case(arg))
        {
            excluded.push(arg.as_str());
        } else {
            missing.push(arg.as_str());
        }
    }
    print_errors(&missing, "not installed");
    print_errors(&excluded, "excluded by --no-dev");
    if !missing.is_empty() || !excluded.is_empty() {
        return Ok(ExitCode::FAILURE);
    }

    let direct_only = filter.is_empty() && !options.all;
    let direct: HashSet<_> = if direct_only {
        link_names(&root, &["require", "require-dev"])
            .chain([root_package.name.to_ascii_lowercase()])
            .collect()
    } else {
        HashSet::new()
    };
    let mut aliases = HashMap::new();
    if direct_only && !options.list {
        for alias in &lock.aliases {
            *aliases.entry(alias.package.as_str()).or_insert(0) += 1;
        }
    }
    let mut by_package = BTreeMap::<_, IndexMap<_, _>>::new();
    let mut by_suggestion = BTreeMap::<_, IndexMap<_, _>>::new();
    let mut names = BTreeSet::new();
    let mut additional = 0;
    let show_packages = !options.list && (options.by_package || !options.by_suggestion);
    let show_suggestions = options.by_suggestion;
    // Composer includes the root as both a repository package and the main package.
    for package in all_packages().chain(std::iter::once(&root_package)) {
        let Some(Json::Object(suggestions)) = &package.suggest else {
            continue;
        };
        let name = package.name.as_str();
        let lower = name.to_ascii_lowercase();
        if !filter.is_empty() && !filter.contains(&lower) {
            continue;
        }
        let included = !direct_only || direct.contains(name);
        let multiplicity = if !included && !options.list {
            1 + usize::from(
                version::branch_alias(&package.extra, package.default_branch, &package.version)
                    .is_some(),
            ) + aliases.get(lower.as_str()).copied().unwrap_or_default()
        } else {
            0
        };
        for (target, reason) in suggestions {
            if providers
                .get(target.as_str())
                .is_some_and(|provider| provider.as_deref() != Some(lower.as_str()))
            {
                continue;
            }
            if !included {
                additional += multiplicity;
                continue;
            }
            if options.list {
                names.insert(target.as_str());
                continue;
            }
            let reason = match reason {
                Json::Text(reason) if reason.trim() == "self.version" => package.version.as_str(),
                Json::Text(reason) => reason.as_str(),
                _ => "",
            };
            if show_packages {
                by_package
                    .entry(name)
                    .or_default()
                    .insert(target.as_str(), reason);
            }
            if show_suggestions {
                by_suggestion
                    .entry(target.as_str())
                    .or_default()
                    .insert(name, reason);
            }
        }
    }
    let mut out = BufWriter::new(io::stdout().lock());
    if options.list {
        for name in names {
            writeln!(out, "{name}")?;
        }
    } else {
        print_groups(&mut out, by_package, "suggests")?;
        if show_packages && show_suggestions {
            writeln!(out, "{}", "-".repeat(78))?;
        }
        print_groups(&mut out, by_suggestion, "is suggested by")?;
        if additional > 0 {
            writeln!(
                out,
                "{additional} additional suggestions by transitive dependencies can be shown with --all"
            )?;
        }
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn read_optional_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<Option<T>> {
    Ok(update::read_optional(path)?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?)
}

type Providers = HashMap<String, Option<String>>;

fn add_provider(providers: &mut Providers, provided: String, name: &str) {
    let provider = providers
        .entry(provided)
        .or_insert_with(|| Some(name.into()));
    if provider.as_deref().is_some_and(|existing| existing != name) {
        *provider = None;
    }
}

fn link_names<'a>(package: &'a Value, fields: &'a [&'a str]) -> impl Iterator<Item = String> + 'a {
    fields
        .iter()
        .flat_map(|&field| package[field].as_object().into_iter().flatten())
        .map(|(name, _)| name.to_ascii_lowercase())
}

fn print_errors(names: &[&str], cause: &str) {
    match names {
        [] => {}
        [name] => eprintln!("Package \"{name}\" is {cause}."),
        names => eprintln!("Packages \"{}\" are {cause}.", names.join("\", \"")),
    }
}

fn print_groups(
    out: &mut impl Write,
    groups: BTreeMap<&str, IndexMap<&str, &str>>,
    action: &str,
) -> io::Result<()> {
    for (name, entries) in groups {
        writeln!(out, "{name} {action}:")?;
        for (name, reason) in entries {
            write!(out, " - {name}")?;
            if !reason.is_empty() && reason != "0" {
                write!(out, ": ")?;
                for character in reason.chars() {
                    match character {
                        '\n' => write!(out, " ")?,
                        character if !character.is_ascii_control() => write!(out, "{character}")?,
                        _ => {}
                    }
                }
            }
            writeln!(out)?;
        }
        writeln!(out)?;
    }
    Ok(())
}
