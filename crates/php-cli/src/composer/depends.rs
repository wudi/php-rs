use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{Value, json};

use super::{Result, constraint::Constraint, install, lockfile, platform_install, update, version};

const DEFAULT_ROOT_VERSION: &str = "1.0.0+no-version-set";

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let (mut locked, mut recursive, mut tree, mut positional) = (false, false, false, false);
    let mut target = None;
    while let Some(arg) = args.next() {
        let value = arg
            .to_str()
            .ok_or("Composer depends argument must be UTF-8")?;
        if !positional {
            match value {
                "--" => {
                    positional = true;
                    continue;
                }
                "-h" | "--help" => {
                    println!(
                        "Usage: php-rs composer depends [--locked] [--recursive | --tree] <package>"
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                "--locked" => locked = true,
                "-r" | "--recursive" => recursive = true,
                "-t" | "--tree" => tree = true,
                "--no-ansi" | "--no-interaction" | "-n" | "--no-plugins" | "--no-scripts" => {}
                "-d" | "--working-dir" => {
                    directory = args.next().ok_or("missing working directory")?.into();
                }
                value if value.starts_with("--working-dir=") => {
                    directory = value["--working-dir=".len()..].into();
                }
                value if value.starts_with('-') => {
                    return Err(format!("unsupported depends option: {value}").into());
                }
                _ => {
                    if target.replace(arg).is_some() {
                        return Err("Too many arguments for depends".into());
                    }
                }
            }
        } else if target.replace(arg).is_some() {
            return Err("Too many arguments for depends".into());
        }
    }
    let target = target.ok_or("Specify a package to inspect")?;
    let target = target.to_str().expect("validated UTF-8");
    let name = target.to_ascii_lowercase();
    let directory = directory.canonicalize()?;
    let mut root = install::read_json(&directory.join("composer.json"))?;
    if root["name"].is_null() {
        root["name"] = json!("__root__");
    }
    if root["version"].is_null() {
        root["version"] = json!(
            env::var("COMPOSER_ROOT_VERSION").unwrap_or_else(|_| DEFAULT_ROOT_VERSION.to_owned())
        );
    }
    let snapshot = if locked {
        let invalid = "A valid composer.lock file is required to run this command with --locked";
        if root["config"]["lock"] == false {
            return Err(invalid.into());
        }
        let lock = install::read_json(&directory.join("composer.lock")).map_err(|_| invalid)?;
        if !lock["packages"].is_array() {
            return Err(invalid.into());
        }
        lock
    } else {
        let vendor = directory.join(install::configured_vendor_directory(&root));
        update::read_optional(&vendor.join("composer/installed.json"))?
            .map(|bytes| serde_json::from_slice::<Value>(&bytes))
            .transpose()?
            .unwrap_or(Value::Null)
    };
    let mut packages: Vec<_> = snapshot
        .as_array()
        .or_else(|| snapshot["packages"].as_array())
        .into_iter()
        .flatten()
        .collect();
    if locked {
        packages.extend(snapshot["packages-dev"].as_array().into_iter().flatten());
    } else if packages.is_empty()
        && ["require", "require-dev"].into_iter().any(|section| {
            root[section]
                .as_object()
                .is_some_and(|links| !links.is_empty())
        })
    {
        println!(
            "No dependencies installed. Try running composer install or update, or use --locked."
        );
        return Ok(ExitCode::FAILURE);
    }
    let overrides = if locked {
        &snapshot["platform-overrides"]
    } else {
        &root["config"]["platform"]
    };
    let platform = if lockfile::is_platform(&name) {
        platform_install::show_packages(overrides)?
    } else {
        Vec::new()
    };
    packages.insert(0, &root);
    packages.extend(
        platform
            .iter()
            .filter(|package| package["_disabled"] != true),
    );
    let matches_name = |package: &&Value| field(package, "name").eq_ignore_ascii_case(&name);
    let matches_link = |package: &&Value| {
        ["provide", "replace"].into_iter().any(|section| {
            package[section]
                .as_object()
                .is_some_and(|links| links.keys().any(|link| link.eq_ignore_ascii_case(&name)))
        })
    };
    let Some(first) = packages
        .iter()
        .copied()
        .find(|package| matches_name(package) || matches_link(package))
    else {
        return Err(format!("Could not find package \"{target}\" in your project").into());
    };
    if let Some(package) = packages.iter().copied().find(matches_name) {
        if lockfile::is_platform(&name) {
            let override_note = if field(package, "description")
                .starts_with("Package overridden via config.platform")
            {
                " (version provided by config.platform)"
            } else {
                ""
            };
            eprintln!(
                "Package \"{target} *\" found in version \"{}\"{override_note}.",
                field(package, "version")
            );
        }
    } else if !lockfile::is_platform(&name) {
        eprintln!(
            "Package \"{target}\" could not be found with constraint \"*\", results below will most likely be incomplete."
        );
    }

    let index = Index::new(packages, &snapshot);
    let rows = index.dependents(&name, recursive || tree, &mut vec![name.as_str()]);
    if rows.is_empty() {
        eprintln!("There is no installed package depending on \"{target}\"");
        return Ok(ExitCode::FAILURE);
    }
    if tree {
        println!(
            "{} {} {}",
            field(first, "name"),
            field(first, "version"),
            field(first, "description")
        );
        print_tree(&rows, "");
    } else {
        print_table(&rows);
    }
    Ok(ExitCode::SUCCESS)
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Relation {
    Require,
    Replace,
    RequireDev,
    Conflict,
}

impl Relation {
    fn key(self) -> &'static str {
        match self {
            Self::Require => "require",
            Self::Replace => "replace",
            Self::RequireDev => "require-dev",
            Self::Conflict => "conflict",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Require => "requires",
            Self::Replace => "replaces",
            Self::RequireDev => "requires (for development)",
            Self::Conflict => "conflicts",
        }
    }
}

struct Link<'a> {
    target: &'a str,
    constraint: &'a str,
    relation: Relation,
    name: String,
}

struct Package<'a> {
    name: String,
    data: &'a Value,
    links: Vec<Link<'a>>,
}

struct Index<'a> {
    packages: Vec<Package<'a>>,
    by_target: HashMap<String, Vec<usize>>,
    versions: HashMap<String, Vec<Constraint>>,
}

impl<'a> Index<'a> {
    fn new(packages: Vec<&'a Value>, snapshot: &Value) -> Self {
        let mut versions = HashMap::<String, Vec<Constraint>>::new();
        for package in &packages {
            if let Some(version) = normalized_version(package) {
                versions
                    .entry(field(package, "name").to_ascii_lowercase())
                    .or_default()
                    .push(Constraint::exact(version));
            }
        }
        for alias in snapshot["aliases"].as_array().into_iter().flatten() {
            if let Some(version) = alias["alias_normalized"].as_str()
                && let Some(versions) = versions.get_mut(field(alias, "package"))
            {
                versions.push(Constraint::exact(version.to_owned()));
            }
        }
        let mut by_target = HashMap::<String, Vec<usize>>::new();
        let packages = packages
            .into_iter()
            .enumerate()
            .map(|(index, data)| {
                let name = field(data, "name").to_ascii_lowercase();
                let mut links = Vec::new();
                let mut targets = HashSet::new();
                let relations = [
                    Relation::Require,
                    Relation::Replace,
                    Relation::RequireDev,
                    Relation::Conflict,
                ];
                for relation in relations
                    .into_iter()
                    .filter(|relation| index == 0 || *relation != Relation::RequireDev)
                {
                    for (target, constraint) in
                        data[relation.key()].as_object().into_iter().flatten()
                    {
                        let Some(constraint) = constraint.as_str() else {
                            continue;
                        };
                        let normalized = target.to_ascii_lowercase();
                        if targets.insert(normalized.clone()) {
                            by_target.entry(normalized.clone()).or_default().push(index);
                        }
                        if relation == Relation::Replace && targets.insert(name.clone()) {
                            by_target.entry(name.clone()).or_default().push(index);
                        }
                        links.push(Link {
                            target,
                            constraint,
                            relation,
                            name: normalized,
                        });
                    }
                }
                Package { name, data, links }
            })
            .collect();
        Self {
            packages,
            by_target,
            versions,
        }
    }

    fn dependents<'b>(
        &'b self,
        name: &'b str,
        recursive: bool,
        path: &mut Vec<&'b str>,
    ) -> Vec<Row<'b>> {
        let mut pending = BTreeSet::new();
        self.enqueue(&mut pending, name, 0);
        let mut names = vec![name];
        let mut rows = Vec::new();
        while let Some(index) = pending.pop_first() {
            let package = &self.packages[index];
            let depth = path.len();
            if names.contains(&package.name.as_str()) {
                for link in package
                    .links
                    .iter()
                    .filter(|link| link.relation == Relation::Replace)
                {
                    let row = self.row(package, link, &link.name, recursive, path);
                    if row.children.is_some() && !names.contains(&link.name.as_str()) {
                        names.push(&link.name);
                        self.enqueue(&mut pending, &link.name, index + 1);
                    }
                    rows.push(row);
                }
            }
            let mut seen = HashSet::new();
            for link in &package.links {
                if !names.contains(&link.name.as_str()) {
                    continue;
                }
                if link.relation == Relation::Conflict {
                    self.conflicts(package, link, &mut rows);
                } else if seen.insert(&link.name) {
                    rows.push(self.row(package, link, &package.name, recursive, path));
                }
            }
            path.truncate(depth);
        }
        rows
    }

    fn conflicts<'b>(
        &'b self,
        package: &'b Package<'a>,
        link: &'b Link<'a>,
        rows: &mut Vec<Row<'b>>,
    ) {
        let Some(versions) = self.versions.get(&link.name) else {
            return;
        };
        let constraint = if link.constraint == "self.version" {
            normalized_version(package.data).map(Constraint::exact)
        } else {
            Constraint::parse(link.constraint)
        };
        if let Some(constraint) = constraint {
            // Composer includes incompatibilities with other versions of the inspected package.
            rows.extend(
                versions
                    .iter()
                    .filter(|version| !constraint.intersects(version))
                    .map(|_| Row {
                        package: package.data,
                        link,
                        children: None,
                    }),
            );
        }
    }

    fn enqueue(&self, pending: &mut BTreeSet<usize>, name: &str, minimum: usize) {
        if let Some(indices) = self.by_target.get(name) {
            pending.extend(&indices[indices.partition_point(|index| *index < minimum)..]);
        }
    }

    fn row<'b>(
        &'b self,
        package: &'b Package<'a>,
        link: &'b Link<'a>,
        next: &'b str,
        recursive: bool,
        path: &mut Vec<&'b str>,
    ) -> Row<'b> {
        let children = if path.contains(&next) {
            None
        } else {
            path.push(next);
            Some(if recursive {
                self.dependents(next, true, path)
            } else {
                Vec::new()
            })
        };
        Row {
            package: package.data,
            link,
            children,
        }
    }
}

fn normalized_version(package: &Value) -> Option<String> {
    package["version_normalized"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| version::normalize(field(package, "version")))
}

struct Row<'a> {
    package: &'a Value,
    link: &'a Link<'a>,
    children: Option<Vec<Row<'a>>>,
}

fn print_tree(rows: &[Row<'_>], prefix: &str) {
    for (index, row) in rows.iter().enumerate() {
        let last = index + 1 == rows.len();
        let branch = if last { "`--" } else { "|--" };
        let name = field(row.package, "name");
        let version = field(row.package, "version");
        let version = if version == DEFAULT_ROOT_VERSION {
            ""
        } else {
            version
        };
        let display = format!("{name} {version}");
        let note = if row.children.is_none() {
            " (circular dependency aborted here)"
        } else {
            ""
        };
        println!(
            "{prefix}{branch}{} ({} {} {}){note}",
            display.trim_end(),
            row.link.relation.description(),
            row.link.target,
            row.link.constraint,
        );
        if let Some(children) = &row.children
            && !children.is_empty()
        {
            let indent = if last { "   " } else { "|  " };
            print_tree(children, &format!("{prefix}{indent}"));
        }
    }
}

fn print_table(rows: &[Row<'_>]) {
    let mut level: Vec<_> = rows.iter().collect();
    let mut rendered = Vec::new();
    let mut seen = HashSet::new();
    let mut widths = [0; 4];
    while !level.is_empty() {
        let mut next = Vec::new();
        let mut lines = Vec::new();
        for row in level {
            let name = field(row.package, "name");
            if !seen.insert((
                name,
                row.link.relation,
                row.link.target,
                row.link.constraint,
            )) {
                continue;
            }
            let version = field(row.package, "version");
            let version = if version == DEFAULT_ROOT_VERSION {
                "-"
            } else {
                version
            };
            let target = format!("{} ({})", row.link.target, row.link.constraint);
            let cells = [
                name,
                version,
                row.link.relation.description(),
                target.as_str(),
            ];
            for (width, value) in widths.iter_mut().zip(cells) {
                *width = (*width).max(value.chars().count());
            }
            lines.push((name, version, row.link.relation.description(), target));
            next.extend(row.children.iter().flatten());
        }
        rendered.push(lines);
        level = next;
    }
    for (name, version, relation, target) in rendered.into_iter().rev().flatten() {
        let [a, b, c, d] = widths;
        println!("{name:a$} {version:b$} {relation:c$} {target:d$} ");
    }
}
