use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{Value, json};

use super::{
    Result, constraint::Constraint, install, lockfile, platform_install, repository, update,
    version,
};

const DEFAULT_ROOT_VERSION: &str = "1.0.0+no-version-set";

pub(super) fn run(mut args: impl Iterator<Item = OsString>, inverted: bool) -> Result<ExitCode> {
    let command = if inverted { "prohibits" } else { "depends" };
    let version_argument = if inverted { " <version>" } else { "" };
    let mut no_cache = false;
    let mut directory = PathBuf::from(".");
    let (mut locked, mut recursive, mut tree, mut positional) = (false, false, false, false);
    let mut parameters = Vec::new();
    while let Some(arg) = args.next() {
        let value = arg
            .to_str()
            .ok_or("Composer dependency query argument must be UTF-8")?;
        if !positional {
            match value {
                "--" => {
                    positional = true;
                    continue;
                }
                "-h" | "--help" => {
                    println!(
                        "Usage: php-rs composer {command} [--locked] [--recursive | --tree] <package>{version_argument}"
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                "--locked" => locked = true,
                "--no-cache" => no_cache = true,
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
                    return Err(format!("unsupported {command} option: {value}").into());
                }
                _ => parameters.push(value.to_owned()),
            }
        } else {
            parameters.push(value.to_owned());
        }
    }
    let [target, tail @ ..] = parameters.as_slice() else {
        return Err("Specify a package to inspect".into());
    };
    let text = match (inverted, tail) {
        (true, [version]) => version.as_str(),
        (true, []) => return Err("Specify a version constraint to inspect".into()),
        (false, []) => "*",
        _ => return Err(format!("Too many arguments for {command}").into()),
    };
    let requested = if inverted {
        Some(
            Constraint::parse(text)
                .ok_or_else(|| format!(r#"Invalid version constraint "{text}""#))?,
        )
    } else {
        None
    };
    let name = target.to_ascii_lowercase();
    let directory = directory.canonicalize()?;
    let manifest_path = directory.join("composer.json");
    let source = std::fs::read(&manifest_path)?;
    let mut root = install::json_from_bytes(&manifest_path, &source)?;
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
    let platform_name = lockfile::is_platform(&name);
    let platform = if inverted || platform_name {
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
    let matches_version = |package: &Value| {
        requested.as_ref().is_none_or(|requested| {
            normalized_version(package)
                .is_some_and(|version| requested.intersects(&Constraint::exact(version)))
        })
    };
    let local = packages
        .iter()
        .copied()
        .filter(matches_name)
        .find(|package| matches_version(package));
    let candidate = if let Some(package) = local {
        if platform_name {
            let override_note = if field(package, "description")
                .starts_with("Package overridden via config.platform")
            {
                " (version provided by config.platform)"
            } else {
                ""
            };
            eprintln!(
                r#"Package "{target} {text}" found in version "{}"{override_note}."#,
                field(package, "version")
            );
        } else if inverted {
            println!(
                r#"Package "{target}" {} is already installed! To find out why, run `composer why {target}`"#,
                field(package, "version")
            );
            return Ok(ExitCode::SUCCESS);
        }
        None
    } else if platform_name {
        requested
            .as_ref()
            .and_then(Constraint::lower_version)
            .map(|version| json!({"name": name, "version": version, "version_normalized": version}))
    } else {
        let any;
        let requirement = if let Some(requested) = &requested {
            requested
        } else {
            any = Constraint::parse("*").expect("match all");
            &any
        };
        let package =
            repository::find_version(&directory, &source, &root, &name, requirement, no_cache)?;
        if package.is_none() {
            eprintln!(
                r#"Package "{target}" could not be found with constraint "{text}", results below will most likely be incomplete."#
            );
        }
        package
    };
    let mut names = vec![name.as_str()];
    let replaced = if inverted {
        packages
            .iter()
            .copied()
            .filter(|package| matches_name(package) || matches_link(package))
            .flat_map(|package| package["replace"].as_object().into_iter().flatten())
            .map(|(target, _)| target.to_ascii_lowercase())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    for name in &replaced {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    packages.extend(candidate.as_ref());
    let index = Index::new(packages, &snapshot);
    let rows = index.dependents(
        &names,
        recursive || tree,
        &mut names.clone(),
        requested.as_ref().map(|version| BlockerQuery {
            version,
            filter_links: text != "*",
        }),
    );
    if rows.is_empty() {
        let range = if inverted && text != "*" {
            format!(" in versions not matching {text}")
        } else {
            String::new()
        };
        eprintln!(r#"There is no installed package depending on "{target}"{range}"#);
    } else if tree {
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
    if inverted && !platform_name {
        let action = if root["require-dev"].get(&name).is_some() {
            "require --dev"
        } else if root["require"].get(&name).is_some() {
            "require"
        } else {
            "update"
        };
        eprintln!(
            r#"Not finding what you were looking for? Try calling `composer {action} "{target}:{text}" --dry-run` to get another view on the problem."#
        );
    }
    Ok(if rows.is_empty() == inverted {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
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
    MissingRootRequirement,
}

impl Relation {
    fn key(self) -> &'static str {
        match self {
            Self::Require => "require",
            Self::Replace => "replace",
            Self::RequireDev => "require-dev",
            Self::Conflict => "conflict",
            Self::MissingRootRequirement => unreachable!(),
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Require => "requires",
            Self::Replace => "replaces",
            Self::RequireDev => "requires (for development)",
            Self::Conflict => "conflicts",
            Self::MissingRootRequirement => "does not require",
        }
    }
}

struct Link<'a> {
    target: &'a str,
    constraint: &'a str,
    relation: Relation,
    name: String,
}

impl Link<'_> {
    fn range(&self, source: &Value) -> Option<Constraint> {
        if self.constraint == "self.version" {
            normalized_version(source).map(Constraint::exact)
        } else {
            Constraint::parse(self.constraint)
        }
    }
}

struct Package<'a> {
    name: String,
    data: &'a Value,
    links: Vec<Link<'a>>,
}

impl Package<'_> {
    fn version_for(&self, name: &str) -> Option<Constraint> {
        if self.name == name {
            return normalized_version(self.data).map(Constraint::exact);
        }
        ["replace", "provide"].into_iter().find_map(|key| {
            let constraint = self.data[key][name].as_str()?;
            if constraint == "self.version" {
                normalized_version(self.data).map(Constraint::exact)
            } else {
                Constraint::parse(constraint)
            }
        })
    }
}

#[derive(Clone, Copy)]
struct BlockerQuery<'a> {
    version: &'a Constraint,
    filter_links: bool,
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
        initial_names: &[&'b str],
        recursive: bool,
        path: &mut Vec<&'b str>,
        requested: Option<BlockerQuery<'_>>,
    ) -> Vec<Row<'b>> {
        let mut pending = BTreeSet::new();
        for name in initial_names {
            self.enqueue(&mut pending, name, 0);
        }
        let mut names = initial_names.to_vec();
        if requested.is_some() {
            pending.extend(
                self.packages
                    .iter()
                    .enumerate()
                    .filter_map(|(position, package)| {
                        names.contains(&package.name.as_str()).then_some(position)
                    }),
            );
        }
        let mut rows = Vec::new();
        while let Some(index) = pending.pop_first() {
            let package = &self.packages[index];
            let depth = path.len();
            let own = names.contains(&package.name.as_str());
            if requested.is_none() && own {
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
                if link.relation != Relation::Conflict
                    && names.contains(&link.name.as_str())
                    && (requested.is_none() || link.relation != Relation::Replace)
                    && seen.insert(&link.name)
                    && requested.is_none_or(|requested| {
                        !requested.filter_links
                            || link
                                .range(package.data)
                                .is_some_and(|range| !range.intersects(requested.version))
                    })
                {
                    rows.push(self.row(package, link, &package.name, recursive, path));
                }
            }
            let conflicts = package
                .links
                .iter()
                .filter(|link| link.relation == Relation::Conflict);
            if own && requested.is_some() {
                for link in conflicts.clone() {
                    self.conflicts(package, link, true, &mut rows);
                }
            }
            for link in conflicts.filter(|link| names.contains(&link.name.as_str())) {
                self.conflicts(package, link, requested.is_some(), &mut rows);
            }
            if own
                && requested.is_some_and(|requested| {
                    normalized_version(package.data).is_some_and(|version| {
                        requested.version.intersects(&Constraint::exact(version))
                    })
                })
            {
                self.requirement_blockers(package, &mut rows);
            }
            path.truncate(depth);
        }
        rows
    }

    fn conflicts<'b>(
        &'b self,
        package: &'b Package<'a>,
        link: &'b Link<'a>,
        inverted: bool,
        rows: &mut Vec<Row<'b>>,
    ) {
        let Some(versions) = self.versions.get(&link.name) else {
            return;
        };
        if let Some(constraint) = link.range(package.data) {
            rows.extend(
                versions
                    .iter()
                    .filter(|version| constraint.intersects(version) == inverted)
                    .map(|_| Row::new(package.data, link, None)),
            );
        }
    }

    fn requirement_blockers<'b>(&'b self, package: &'b Package<'a>, rows: &mut Vec<Row<'b>>) {
        let root = &self.packages[0];
        for link in package
            .links
            .iter()
            .filter(|link| link.relation == Relation::Require)
        {
            let Some(required) = link.range(package.data) else {
                continue;
            };
            if lockfile::is_platform(&link.name) {
                if self.versions.get(&link.name).is_some_and(|versions| {
                    versions.iter().any(|version| required.intersects(version))
                }) {
                    continue;
                }
                let detail = self
                    .packages
                    .iter()
                    .find(|installed| installed.name == link.name)
                    .map_or_else(
                        || "but it is missing".to_owned(),
                        |installed| {
                            format!("but {} is installed", field(installed.data, "version"))
                        },
                    );
                rows.push(
                    Row::new(package.data, link, None)
                        .with_constraint(format!("{} {detail}", link.constraint)),
                );
                continue;
            }
            let Some((installed, version)) = self
                .packages
                .iter()
                .find_map(|installed| Some((installed, installed.version_for(&link.name)?)))
            else {
                continue;
            };
            if required.intersects(&version) {
                continue;
            }
            rows.push(Row::new(package.data, link, None));
            if let Some(root_link) = root
                .links
                .iter()
                .filter(|link| matches!(link.relation, Relation::Require | Relation::RequireDev))
                .find(|root_link| {
                    installed.version_for(&root_link.name).is_some()
                        && root_link
                            .range(root.data)
                            .is_some_and(|range| !range.intersects(&required))
                })
            {
                rows.push(Row::new(root.data, root_link, None));
            } else {
                rows.push(Row {
                    package: root.data,
                    target: link.target,
                    constraint: Cow::Owned(format!(
                        "but {} is installed",
                        field(installed.data, "version")
                    )),
                    relation: Relation::MissingRootRequirement,
                    children: None,
                });
            }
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
                self.dependents(&[next], true, path, None)
            } else {
                Vec::new()
            })
        };
        Row::new(package.data, link, children)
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
    target: &'a str,
    constraint: Cow<'a, str>,
    relation: Relation,
    children: Option<Vec<Row<'a>>>,
}

impl<'a> Row<'a> {
    fn new(package: &'a Value, link: &'a Link<'_>, children: Option<Vec<Self>>) -> Self {
        Self {
            package,
            target: link.target,
            constraint: Cow::Borrowed(link.constraint),
            relation: link.relation,
            children,
        }
    }

    fn with_constraint(mut self, constraint: String) -> Self {
        self.constraint = Cow::Owned(constraint);
        self
    }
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
            row.relation.description(),
            row.target,
            row.constraint.as_ref(),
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
            if !seen.insert((name, row.relation, row.target, row.constraint.as_ref())) {
                continue;
            }
            let version = field(row.package, "version");
            let version = if version == DEFAULT_ROOT_VERSION {
                "-"
            } else {
                version
            };
            let target = format!("{} ({})", row.target, row.constraint.as_ref());
            let cells = [name, version, row.relation.description(), target.as_str()];
            for (width, value) in widths.iter_mut().zip(cells) {
                *width = (*width).max(value.chars().count());
            }
            lines.push((name, version, row.relation.description(), target));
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
