use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use php_engine::builtins::datetime::parse_and_format_utc;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    Result, constraint::Constraint, install, license, lockfile, platform_install, update, version,
};

#[derive(Default)]
struct Options {
    locked: bool,
    platform: bool,
    installed: bool,
    root: bool,
    direct: bool,
    names: bool,
    paths: bool,
    tree: bool,
    no_dev: bool,
    json: bool,
    strict: bool,
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let args: Vec<_> = args.collect();
    if args
        .iter()
        .take_while(|arg| arg.as_os_str() != "--")
        .any(|arg| matches!(arg.to_str(), Some("--latest" | "-l" | "--outdated" | "-o")))
    {
        return super::outdated::run(args.into_iter(), true);
    }
    let mut args = args.into_iter();
    let mut options = Options::default();
    let mut directory = PathBuf::from(".");
    let mut parameters = Vec::new();
    let mut positional = false;
    while let Some(arg) = args.next() {
        let value = arg.to_str().ok_or("Composer show argument must be UTF-8")?;
        if positional {
            parameters.push(arg);
            continue;
        }
        match value {
            "--" => positional = true,
            "--help" | "-h" => {
                println!(
                    "Usage: php-rs composer show [--locked | --platform] [--tree] [--direct] [--no-dev] [--format text|json] [package [version]]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "--locked" => options.locked = true,
            "--platform" | "-p" => options.platform = true,
            "--installed" | "-i" => options.installed = true,
            "--self" | "-s" => options.root = true,
            "--direct" | "-D" => options.direct = true,
            "--name-only" | "-N" => options.names = true,
            "--path" | "-P" => options.paths = true,
            "--tree" | "-t" => options.tree = true,
            "--no-dev" => options.no_dev = true,
            "--strict" => options.strict = true,
            "--no-ansi" | "--no-interaction" | "-n" | "--no-plugins" => {}
            "-d" | "--working-dir" => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            "--format" | "-f" => {
                let format = args.next().ok_or("missing format")?;
                options.json = parse_format(&format.to_string_lossy())?;
            }
            value if value.starts_with("--working-dir=") => {
                directory = value["--working-dir=".len()..].into();
            }
            value if value.starts_with("--format=") => {
                options.json = parse_format(&value["--format=".len()..])?;
            }
            value if value.starts_with('-') => {
                return Err(format!("unsupported show option: {value}").into());
            }
            _ => parameters.push(arg),
        }
    }
    if parameters.len() > 2 {
        return Err("Too many arguments for show".into());
    }
    if options.tree && options.paths {
        return Err("The --tree (-t) option is not usable in combination with --path (-P)".into());
    }
    if options.platform && options.direct {
        return Err("The --direct (-D) option is not usable in combination with --all, --platform (-p) or --available (-a)".into());
    }
    let root = directory.canonicalize()?;
    let manifest_path = super::manifest_path(&root);
    let has_manifest = manifest_path.try_exists()?;
    let manifest = if options.platform && !has_manifest && !options.root {
        json!({})
    } else {
        install::read_json(&manifest_path)?
    };
    let vendor = root.join(install::configured_vendor_directory(&manifest));
    let root_only = options.root && !options.locked && !options.installed;
    let mut root_package = if options.root {
        super::root_package::enrich(&root, &manifest, None).into_owned()
    } else {
        manifest.clone()
    };
    if root_package["name"].is_null() {
        root_package["name"] = json!("__root__");
    }
    if root_only {
        if options.names {
            println!("{}", field(&root_package, "name"));
        } else {
            if !parameters.is_empty() {
                return Err("You cannot use --self together with a package name".into());
            }
            if options.paths {
                print!("{} ", field(&root_package, "name"));
                return Err("root package has no installation path".into());
            }
            if options.tree {
                let graph = TreeIndex::new(&[&root_package], &Value::Null);
                display_trees([&root_package], &graph, options.json)?;
            } else {
                display_package(&root_package, Some(PathBuf::new()), &options)?;
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    if options.platform && options.paths && !has_manifest {
        eprintln!("No composer.json found in the current directory, disabling \"path\" option");
        options.paths = false;
    }
    let snapshot = if options.platform {
        options.locked = false;
        json!({"packages": platform_install::show_packages(&manifest["config"]["platform"])?})
    } else if options.locked {
        if manifest["config"]["lock"] == false {
            return Err("A valid composer.json and composer.lock files is required to run this command with --locked".into());
        }
        install::read_json(&super::lockfile::path_for_manifest(&manifest_path)).map_err(|_| {
            "A valid composer.json and composer.lock files is required to run this command with --locked"
        })?
    } else {
        update::read_optional(&vendor.join("composer/installed.json"))?
            .map(|bytes| serde_json::from_slice::<Value>(&bytes))
            .transpose()?
            .unwrap_or(Value::Null)
    };
    if options.locked && !snapshot["packages"].is_array() {
        return Err("A valid composer.json and composer.lock files is required to run this command with --locked".into());
    }
    let mut packages: Vec<_> = snapshot
        .as_array()
        .or_else(|| snapshot["packages"].as_array())
        .into_iter()
        .flatten()
        .collect();
    if options.locked {
        if !options.no_dev {
            packages.extend(snapshot["packages-dev"].as_array().into_iter().flatten());
        }
    } else if options.no_dev && !options.platform {
        packages = production_packages(&manifest, &packages);
    }
    if options.root && !options.platform {
        packages.push(&root_package);
    }
    let direct: HashSet<_> = ["require", "require-dev"]
        .into_iter()
        .flat_map(|section| {
            manifest[section]
                .as_object()
                .into_iter()
                .flat_map(|links| links.keys())
        })
        .map(|name| name.to_ascii_lowercase())
        .collect();
    if packages.is_empty()
        && !options.locked
        && !options.platform
        && direct.iter().any(|name| !lockfile::is_platform(name))
    {
        eprintln!("No dependencies installed. Try running composer install or update.");
    }

    let paths = |package: &Value| {
        if std::ptr::eq(package, &root_package) {
            Some(PathBuf::new())
        } else {
            package_path(package, &vendor)
        }
    };
    let package_filter = parameters.first().and_then(|value| value.to_str());
    let tree = options.tree.then(|| {
        let enabled: Vec<_> = packages
            .iter()
            .copied()
            .filter(|package| package["_disabled"] != true)
            .collect();
        TreeIndex::new(&enabled, &snapshot)
    });
    if let Some(name) = package_filter.filter(|name| !name.contains('*')) {
        let required = parameters
            .get(1)
            .and_then(|value| value.to_str())
            .map(|text| Constraint::parse(text).ok_or("invalid requested package version"))
            .transpose()?;
        let package = if let Some(tree) = &tree {
            tree.matching(name, required.as_ref())
        } else {
            packages.iter().copied().find(|package| {
            package["_disabled"] != true && field(package, "name").eq_ignore_ascii_case(name) &&
                required.as_ref().is_none_or(|requirement| {
                    version::normalize(field(package, "version")).is_some_and(|normalized| {
                        requirement.intersects(&Constraint::exact(normalized))
                    })
                })
            })
        }.ok_or_else(|| format!("Package \"{name}\" not found{}, try using --available (-a) to show all available packages.", if options.locked { " in lock file" } else { "" }))?;
        if options.direct && !direct.contains(&field(package, "name").to_ascii_lowercase()) {
            return Err(format!(
                "Package \"{name}\" is installed but not a direct dependent of the root package."
            )
            .into());
        }
        if let Some(tree) = &tree {
            display_trees([package], tree, options.json)?;
        } else {
            let path = (!options.platform).then(|| paths(package)).flatten();
            display_package(package, path, &options)?;
        }
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(tree) = &tree {
        let mut roots: Vec<_> = packages
            .iter()
            .copied()
            .filter(|package| {
                package["_disabled"] != true
                    && direct.contains(&field(package, "name").to_ascii_lowercase())
            })
            .collect();
        roots.sort_by_key(|package| field(package, "name"));
        display_trees(roots, tree, options.json)?;
        return Ok(ExitCode::SUCCESS);
    }
    let pattern = package_filter
        .map(|pattern| {
            Regex::new(&format!(
                r"(?i)^{}$",
                regex::escape(pattern).replace(r"\*", ".*")
            ))
        })
        .transpose()?;
    let selected: BTreeMap<_, _> = packages
        .iter()
        .filter_map(|package| {
            let name = package["name"].as_str()?;
            let key = name.to_ascii_lowercase();
            ((!options.direct || direct.contains(&key))
                && (package["_disabled"] == true
                    || pattern
                        .as_ref()
                        .is_none_or(|pattern| pattern.is_match(name))))
            .then_some((key, *package))
        })
        .collect();
    if options.json {
        let entries: Vec<_> = selected
            .values()
            .map(|package| {
                let name = field(package, "name");
                let mut data = json!({
                    "name": name,
                    "direct-dependency": direct.contains(&name.to_ascii_lowercase()),
                    "abandoned": false,
                });
                if !options.names {
                    data["homepage"] = package["homepage"].clone();
                    data["source"] = package["support"]["source"]
                        .as_str()
                        .filter(|url| !url.is_empty())
                        .map_or_else(|| package["source"]["url"].clone(), |url| json!(url));
                    if options.paths {
                        data["path"] =
                            path_json(package, paths(package), true).unwrap_or(Value::Null);
                    } else {
                        data["version"] = json!(full_version(package));
                        data["description"] = package["description"].clone();
                    }
                }
                data
            })
            .collect();
        if entries.is_empty() {
            print_json(&json!([]))?;
        } else {
            let section = if options.platform {
                "platform"
            } else if options.locked {
                "locked"
            } else {
                "installed"
            };
            print_json(&json!({(section): entries}))?;
        }
    } else {
        print_list(selected.values().copied(), &paths, &options);
    }
    Ok(if options.strict && !selected.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn parse_format(format: &str) -> Result<bool> {
    match format {
        "text" => Ok(false),
        "json" => Ok(true),
        _ => {
            Err(format!("Unsupported format \"{format}\". See help for supported formats.").into())
        }
    }
}

struct TreeIndex<'a> {
    providers: HashMap<String, Vec<&'a Value>>,
    aliases: HashMap<&'a str, Vec<(&'a str, &'a str)>>,
}

impl<'a> TreeIndex<'a> {
    fn new(packages: &[&'a Value], snapshot: &'a Value) -> Self {
        let mut providers = HashMap::<String, Vec<&Value>>::new();
        for &package in packages {
            for name in package_names(package) {
                providers
                    .entry(name.to_ascii_lowercase())
                    .or_default()
                    .push(package);
            }
        }
        let mut aliases = HashMap::<&str, Vec<(&str, &str)>>::new();
        for alias in snapshot["aliases"].as_array().into_iter().flatten() {
            if let (Some(name), Some(version), Some(normalized)) = (
                alias["package"].as_str(),
                alias["version"].as_str(),
                alias["alias_normalized"].as_str(),
            ) {
                aliases.entry(name).or_default().push((version, normalized));
            }
        }
        Self { providers, aliases }
    }

    fn matching(&self, name: &str, requirement: Option<&Constraint>) -> Option<&'a Value> {
        let name = name.to_ascii_lowercase();
        let mut candidates = self
            .providers
            .get(&name)?
            .iter()
            .copied()
            .filter(|package| {
                lockfile::is_platform(&name) || field(package, "name").eq_ignore_ascii_case(&name)
            });
        if let Some(requirement) = requirement {
            candidates
                .filter(|package| self.satisfies(package, &name, requirement))
                .max_by(|left, right| {
                    let left = field(left, "version");
                    let right = field(right, "version");
                    php_engine::builtins::funcs::version_cmp(left.as_bytes(), right.as_bytes())
                        .cmp(&0)
                })
        } else {
            candidates.next_back()
        }
    }

    fn satisfies(&self, package: &Value, target: &str, requirement: &Constraint) -> bool {
        let name = field(package, "name");
        let pretty = field(package, "version");
        let normalized = package["version_normalized"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| version::normalize(pretty));
        if !target.eq_ignore_ascii_case(name) {
            return ["provide", "replace"].into_iter().any(|section| {
                let Some(text) = package[section][target].as_str() else {
                    return false;
                };
                let range = if text == "self.version" {
                    normalized.clone().map(Constraint::exact)
                } else {
                    Constraint::parse(text)
                };
                range.is_some_and(|range| range.intersects(requirement))
            });
        }
        normalized
            .as_ref()
            .is_some_and(|version| requirement.intersects(&Constraint::exact(version.clone())))
            || self
                .aliases
                .get(name)
                .into_iter()
                .flatten()
                .any(|(version, alias)| {
                    (version == &pretty || Some(*version) == normalized.as_deref())
                        && requirement.intersects(&Constraint::exact((*alias).into()))
                })
    }

    fn children(
        &self,
        package: &'a Value,
        branch: &mut HashSet<&'a str>,
    ) -> Vec<TreeRequirement<'a>> {
        package["require"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, text)| {
                let text = text.as_str()?;
                let name = name.as_str();
                let installed = self
                    .providers
                    .get(name)
                    .and_then(|providers| providers.first())
                    .map(|package| field(package, "version"));
                let inserted = branch.insert(name);
                let children = if inserted {
                    let range = if text == "self.version" {
                        version::normalize(field(package, "version")).map(Constraint::exact)
                    } else {
                        Constraint::parse(text)
                    };
                    let children = range
                        .as_ref()
                        .and_then(|range| self.matching(name, Some(range)))
                        .map_or_else(Vec::new, |target| self.children(target, branch));
                    branch.remove(name);
                    children
                } else {
                    Vec::new()
                };
                Some(TreeRequirement {
                    name,
                    version: text,
                    installed,
                    children,
                    circular: !inserted,
                })
            })
            .collect()
    }
}

#[derive(Serialize)]
struct TreePackage<'a> {
    name: &'a str,
    version: &'a str,
    description: Option<&'a str>,
    #[serde(rename = "requires", skip_serializing_if = "Vec::is_empty")]
    children: Vec<TreeRequirement<'a>>,
}

#[derive(Serialize)]
struct TreeRequirement<'a> {
    name: &'a str,
    version: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<&'a str>,
    #[serde(rename = "requires", skip_serializing_if = "Vec::is_empty")]
    children: Vec<TreeRequirement<'a>>,
    #[serde(skip)]
    circular: bool,
}

fn display_trees<'a>(
    packages: impl IntoIterator<Item = &'a Value>,
    graph: &TreeIndex<'a>,
    json: bool,
) -> Result<()> {
    let trees: Vec<_> = packages
        .into_iter()
        .map(|package| {
            let name = field(package, "name");
            TreePackage {
                name,
                version: field(package, "version"),
                description: package["description"].as_str(),
                children: graph.children(package, &mut HashSet::from([name])),
            }
        })
        .collect();
    if json {
        #[derive(Serialize)]
        struct Output<'a> {
            installed: Vec<TreePackage<'a>>,
        }
        print_json(&Output { installed: trees })?;
    } else {
        for tree in trees {
            let description = tree
                .description
                .and_then(|text| text.split(['\r', '\n']).find(|line| !line.is_empty()));
            print!("{} {}", tree.name, tree.version);
            if let Some(description) = description {
                print!(" {description}");
            }
            println!();
            print_branches(&tree.children, &mut String::new(), 0);
        }
    }
    Ok(())
}

fn print_branches(requirements: &[TreeRequirement<'_>], prefix: &mut String, depth: usize) {
    for (index, requirement) in requirements.iter().enumerate() {
        let last = index + 1 == requirements.len();
        let branch = if last { "`--" } else { "|--" };
        let circular = if depth > 0 && requirement.circular {
            " (circular dependency aborted here)"
        } else {
            ""
        };
        println!(
            "{prefix}{branch}{} {}{circular}",
            requirement.name, requirement.version
        );
        let previous = prefix.len();
        prefix.push_str(if last { "   " } else { "|  " });
        print_branches(&requirement.children, prefix, depth + 1);
        prefix.truncate(previous);
    }
}

pub(super) fn production_packages<'a>(manifest: &Value, packages: &[&'a Value]) -> Vec<&'a Value> {
    let mut providers = HashMap::<String, Vec<usize>>::new();
    for (index, package) in packages.iter().enumerate() {
        for name in package_names(package) {
            providers
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(index);
        }
    }
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    pending.push(manifest);
    while let Some(package) = pending.pop() {
        for name in package["require"]
            .as_object()
            .into_iter()
            .flat_map(|links| links.keys())
        {
            for &index in providers
                .get(&name.to_ascii_lowercase())
                .into_iter()
                .flatten()
            {
                if seen.insert(index) {
                    let package = packages[index];
                    result.push(package);
                    pending.push(package);
                }
            }
        }
    }
    result
}

fn package_names(package: &Value) -> Vec<&str> {
    let mut names = vec![
        package["_platform_name"]
            .as_str()
            .unwrap_or_else(|| field(package, "name")),
    ];
    for section in ["provide", "replace"] {
        for name in package[section]
            .as_object()
            .into_iter()
            .flat_map(|links| links.keys())
        {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
    }
    names
}

pub(super) fn package_path(package: &Value, vendor: &Path) -> Option<PathBuf> {
    if package["type"] == "metapackage" {
        None
    } else if let Some(path) = package["install-path"].as_str() {
        Some(vendor.join("composer").join(path))
    } else {
        Some(vendor.join(package["target-dir"].as_str().map_or_else(
            || field(package, "name").to_owned(),
            |target| format!("{}/{target}", field(package, "name")),
        )))
    }
}

fn path_json(package: &Value, path: Option<PathBuf>, listing: bool) -> Option<Value> {
    match path {
        Some(path) => path
            .canonicalize()
            .ok()
            .map(|path| json!(path))
            .or_else(|| listing.then_some(json!(false))),
        None if package["type"] == "metapackage" => Some(Value::Null),
        None => None,
    }
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn full_version(package: &Value) -> String {
    full_version_for(package, field(package, "version"))
}

pub(super) fn full_version_for(package: &Value, version: &str) -> String {
    let source = field(&package["source"], "type");
    let dist = field(&package["dist"], "reference");
    if !(version::normalize(version).is_some_and(|version| version::is_dev(&version))
        && (matches!(source, "hg" | "git") || source.is_empty() && !dist.is_empty()))
    {
        return version.to_owned();
    }
    let reference = package["source"]["reference"]
        .as_str()
        .filter(|reference| !reference.is_empty())
        .or_else(|| package["dist"]["reference"].as_str());
    match reference {
        Some(reference) if reference.len() == 40 && reference.is_ascii() => {
            format!("{version} {}", &reference[..7])
        }
        Some(reference) => format!("{version} {reference}"),
        None => version.to_owned(),
    }
}

fn print_list<'a>(
    packages: impl Iterator<Item = &'a Value>,
    paths: &impl Fn(&Value) -> Option<PathBuf>,
    options: &Options,
) {
    let rows: Vec<_> = packages
        .map(|package| (package, full_version(package)))
        .collect();
    let name_width = rows
        .iter()
        .map(|(package, _)| field(package, "name").len())
        .max()
        .unwrap_or(0);
    let version_width = rows
        .iter()
        .map(|(_, version)| version.trim_start_matches('v').len())
        .max()
        .unwrap_or(0);
    let terminal = env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(80);
    for (package, version) in &rows {
        let name = field(package, "name");
        if options.names {
            println!("{name}");
        } else if options.paths {
            println!("{name} {}", resolved_path(paths(package)));
        } else {
            let version = version.trim_start_matches('v');
            let write_version = name_width + version_width + 3 <= terminal;
            let write_description = name_width + version_width + 24 <= terminal;
            if !write_version && !write_description {
                println!("{name}");
                continue;
            }
            print!("{name:name_width$}");
            if write_version {
                if write_description {
                    print!(" {version:version_width$}");
                } else {
                    print!(" {version}");
                }
            }
            if write_description && let Some(description) = package["description"].as_str() {
                let description = description
                    .split(['\r', '\n'])
                    .find(|line| !line.is_empty())
                    .unwrap_or_default();
                let remaining = terminal.saturating_sub(name_width + version_width + 4);
                if description.chars().count() > remaining {
                    print!(
                        " {}...",
                        description
                            .chars()
                            .take(remaining.saturating_sub(3))
                            .collect::<String>()
                    );
                } else {
                    print!(" {description}");
                }
            }
            println!();
        }
    }
}

fn resolved_path(path: Option<PathBuf>) -> String {
    path.map_or_else(
        || "null".to_owned(),
        |path| {
            path.canonicalize()
                .ok()
                .map_or_else(String::new, |path| path.to_string_lossy().into_owned())
        },
    )
}

const LINKS: [(&str, &str, &str); 5] = [
    ("require", "requires", "requires"),
    ("require-dev", "devRequires", "requires (dev)"),
    ("provide", "provides", "provides"),
    ("conflict", "conflicts", "conflicts"),
    ("replace", "replaces", "replaces"),
];

fn licenses(package: &Value) -> impl Iterator<Item = &str> {
    let value = &package["license"];
    value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
        .iter()
        .filter_map(Value::as_str)
}

fn display_package(package: &Value, path: Option<PathBuf>, options: &Options) -> Result<()> {
    if options.paths {
        println!("{} {}", field(package, "name"), resolved_path(path));
    } else if options.json {
        print_json(&detail_json(package, path))?;
    } else {
        print_package(package, path, None, package);
    }
    Ok(())
}

pub(super) fn detail_json(package: &Value, path: Option<PathBuf>) -> Value {
    let mut data = json!({
        "name": package["name"], "description": package["description"],
        "keywords": package["keywords"].as_array().cloned().unwrap_or_default(),
        "type": package["type"].as_str().unwrap_or("library"),
        "homepage": package["homepage"],
        "names": package_names(package), "versions": [package["version"].clone()],
    });
    let entries: Vec<_> = licenses(package).map(|id| {
        license::lookup(id).map_or_else(|| json!(id), |license| json!({
            "name": license.name, "osi": id, "url": format!("https://spdx.org/licenses/{}.html#licenseText", license.id)
        }))
    }).collect();
    if !entries.is_empty() {
        data["licenses"] = json!(entries);
    }
    for section in ["source", "dist"] {
        if package[section]["type"].is_string() {
            data[section] = json!({
                "type": package[section]["type"], "url": package[section]["url"],
                "reference": package[section]["reference"],
            });
        }
    }
    if let Some(path) = path_json(package, path, false) {
        data["path"] = path;
    }
    if let Some((_, release)) = release_date(package) {
        data["released"] = json!(release);
    }
    if package["abandoned"] == true || package["abandoned"].is_string() {
        data["replacement"] = json!(package["abandoned"].as_str());
    }
    for (section, key) in [
        ("suggest", "suggests"),
        ("support", "support"),
        ("include-path", "include_path"),
    ] {
        if nonempty(&package[section]) {
            data[key] = package[section].clone();
        }
    }
    if nonempty(&package["autoload"]) {
        let mut output = serde_json::Map::new();
        for kind in ["psr-0", "psr-4", "classmap"] {
            if nonempty(&package["autoload"][kind]) {
                let mut entry = package["autoload"][kind].clone();
                if let Some(entries) = entry.as_object_mut() {
                    if let Some(value) = entries.remove("") {
                        entries.insert("*".into(), value);
                    }
                    for value in entries.values_mut().filter(|value| **value == "") {
                        *value = json!(".");
                    }
                }
                output.insert(kind.into(), entry);
            }
        }
        data["autoload"] = if output.is_empty() {
            json!([])
        } else {
            json!(output)
        };
    }
    for (section, key, _) in LINKS {
        if nonempty(&package[section]) {
            data[key] = package[section].clone();
        }
    }
    data
}

fn nonempty(value: &Value) -> bool {
    value.as_object().is_some_and(|value| !value.is_empty())
        || value.as_array().is_some_and(|value| !value.is_empty())
}

pub(super) fn release_date(package: &Value) -> Option<(i64, String)> {
    let date = package["time"].as_str()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let (released, _, date) = parse_and_format_utc(date.as_bytes(), b"c", now)?;
    Some((released, String::from_utf8(date).ok()?))
}

pub(super) fn print_package(
    package: &Value,
    path: Option<PathBuf>,
    latest: Option<&str>,
    shown: &Value,
) {
    println!("name     : {}", field(package, "name"));
    println!("descrip. : {}", field(package, "description"));
    println!("keywords : {}", strings(&package["keywords"]));
    println!("versions : * {}", field(package, "version"));
    if let Some((released, date)) = release_date(package) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let days = now.abs_diff(released) / 86_400;
        let relative = match days {
            0 if now.div_euclid(86_400) == released.div_euclid(86_400) => "today".into(),
            0..=6 => "this week".into(),
            7..=13 => "last week".into(),
            14..=29 => format!("{} weeks ago", days / 7),
            30..=364 => format!(
                "{} month{} ago",
                days / 30,
                if days / 30 == 1 { "" } else { "s" }
            ),
            _ => format!(
                "{} year{} ago",
                days / 365,
                if days / 365 == 1 { "" } else { "s" }
            ),
        };
        println!(
            "released : {}, {relative}",
            date.split_once('T').map_or(date.as_str(), |(date, _)| date)
        );
    }
    if let Some(latest) = latest {
        println!("latest   : {latest}");
    }
    println!(
        "type     : {}",
        package["type"].as_str().unwrap_or("library")
    );
    for id in licenses(package) {
        if let Some(license) = license::lookup(id) {
            let approval = if license.osi_approved {
                " (OSI approved)"
            } else {
                ""
            };
            println!(
                "license  : {} ({id}){approval} https://spdx.org/licenses/{}.html#licenseText",
                license.name, license.id
            );
        } else {
            println!("license  : {id}");
        }
    }
    println!("homepage : {}", field(package, "homepage"));
    for (label, key) in [("source   ", "source"), ("dist     ", "dist")] {
        let location = &package[key];
        println!(
            "{label}: [{}] {} {}",
            field(location, "type"),
            field(location, "url"),
            field(location, "reference")
        );
    }
    if package["_platform_name"].is_null() {
        println!("path     : {}", resolved_path(path));
    }
    println!("names    : {}", package_names(package).join(", "));
    if shown["abandoned"] == true || shown["abandoned"].is_string() {
        let replacement = shown["abandoned"]
            .as_str()
            .map_or_else(String::new, |name| {
                format!(" The author suggests using the {name} package instead.")
            });
        eprintln!("Attention: This package is abandoned and no longer maintained.{replacement}");
    }
    if let Some(support) = package["support"]
        .as_object()
        .filter(|support| !support.is_empty())
    {
        println!("\nsupport");
        for (name, value) in support {
            println!("{name} : {}", value.as_str().unwrap_or_default());
        }
    }
    if let Some(entries) = package["autoload"]
        .as_object()
        .filter(|entries| !entries.is_empty())
    {
        println!("\nautoload");
        for (kind, data) in entries {
            println!("{kind}");
            if matches!(kind.as_str(), "psr-0" | "psr-4") {
                for (name, path) in data.as_object().into_iter().flatten() {
                    let name = if name.is_empty() { "*" } else { name };
                    let path = path.as_str().map_or_else(
                        || strings(path),
                        |path| {
                            if path.is_empty() {
                                ".".into()
                            } else {
                                path.to_owned()
                            }
                        },
                    );
                    println!("{name} => {path}");
                }
            } else if kind == "classmap" {
                println!("{}", strings(data));
            }
        }
        if nonempty(&package["include-path"]) {
            println!("include-path\n{}", strings(&package["include-path"]));
        }
    }
    for (section, heading) in [
        ("require", "requires"),
        ("require-dev", "requires (dev)"),
        ("suggest", "suggests"),
        ("provide", "provides"),
        ("conflict", "conflicts"),
        ("replace", "replaces"),
    ] {
        if let Some(links) = package[section]
            .as_object()
            .filter(|links| !links.is_empty())
        {
            println!("\n{heading}");
            for (name, version) in links {
                println!("{name} {}", version.as_str().unwrap_or_default());
            }
        }
    }
}

fn strings(entries: &Value) -> String {
    entries
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn print_json(data: &impl Serialize) -> Result<()> {
    let mut serializer = serde_json::Serializer::with_formatter(
        io::stdout().lock(),
        serde_json::ser::PrettyFormatter::with_indent(b"    "),
    );
    data.serialize(&mut serializer)?;
    serializer.into_inner().write_all(b"\n")?;
    Ok(())
}
