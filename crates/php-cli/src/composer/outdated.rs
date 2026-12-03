use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use php_engine::builtins::datetime::parse_and_format_utc;
use regex::Regex;
use serde_json::{Value, json};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::{
    Result, advisory::Policy, constraint::Constraint, cooldown, install, lockfile::Json,
    platform_install, repository, show, update, version,
};

#[derive(Default)]
struct Options {
    all: bool,
    only_outdated: bool,
    locked: bool,
    direct: bool,
    no_dev: bool,
    strict: bool,
    major: bool,
    minor: bool,
    patch: bool,
    age: bool,
    json: bool,
    no_cache: bool,
    period: Option<String>,
    ignore: Vec<Regex>,
    platform: platform_install::Filter,
    ignore_platform: bool,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>, as_show: bool) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut options = Options::default();
    let mut package = None;
    let mut positional = false;
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer outdated arguments must be UTF-8")?;
        let (key, attached) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        if !positional {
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
                "--" => {
                    positional = true;
                    continue;
                }
                "--help" | "-h" => {
                    println!(
                        "Usage: php-rs composer outdated [--all] [--locked] [--direct] [--strict] [--format text|json] [package]"
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                "--all" | "-a" => options.all = true,
                "--latest" | "-l" if as_show => {}
                "--outdated" | "-o" => options.only_outdated = true,
                "--locked" => options.locked = true,
                "--direct" | "-D" => options.direct = true,
                "--no-dev" => options.no_dev = true,
                "--strict" => options.strict = true,
                "--major-only" | "-M" => options.major = true,
                "--minor-only" | "-m" => options.minor = true,
                "--patch-only" | "-p" => options.patch = true,
                "--sort-by-age" | "-A" => options.age = true,
                "--no-cache" => options.no_cache = true,
                "--cooldown-period" => options.period = Some(value()?),
                "--ignore" => options.ignore.push(update::package_pattern(&value()?)?),
                "--ignore-platform-reqs" => options.ignore_platform = true,
                "--ignore-platform-req" => options.platform.add(&value()?)?,
                "--working-dir" | "-d" => directory = value()?.into(),
                "--format" | "-f" => {
                    let format = value()?;
                    match format.as_str() {
                        "json" => options.json = true,
                        "text" => options.json = false,
                        _ => {
                            eprintln!(
                                "Unsupported format \"{format}\". See help for supported formats."
                            );
                            return Ok(ExitCode::FAILURE);
                        }
                    }
                }
                "--no-scripts" | "--no-plugins" | "--no-ansi" | "--no-interaction" | "-n" => {}
                _ if key.starts_with('-') => {
                    return Err(format!("unsupported outdated argument: {arg}").into());
                }
                _ => {
                    if package.replace(arg).is_some() {
                        return Err("outdated expects one package filter".into());
                    }
                }
            }
        } else if package.replace(arg).is_some() {
            return Err("outdated expects one package filter".into());
        }
    }
    options.only_outdated = if as_show {
        options.only_outdated
    } else {
        !options.all
    };
    report(&directory.canonicalize()?, package.as_deref(), options)
}

fn report(root: &Path, filter: Option<&str>, options: Options) -> Result<ExitCode> {
    let manifest_path = super::manifest_path(root);
    let bytes = std::fs::read(&manifest_path)?;
    let manifest = install::json_from_bytes(&manifest_path, &bytes)?;
    let manifest = super::root_package::enrich(root, &manifest, None);
    if manifest["version"] == super::root_package::DEFAULT_VERSION
        && let Some(name) = manifest["name"].as_str()
        && name != "__root__"
        && manifest["type"] != "project"
    {
        eprintln!(
            "Composer could not detect the root package ({name}) version, defaulting to '1.0.0'. See https://getcomposer.org/root-version"
        );
    }
    let vendor = root.join(install::configured_vendor_directory(&manifest));
    let snapshot = if options.locked {
        if manifest["config"]["lock"] == false {
            return Err("A valid composer.json and composer.lock files is required to run this command with --locked".into());
        }
        install::read_json(&super::lockfile::path_for_manifest(&manifest_path))?
    } else {
        update::read_optional(&vendor.join("composer/installed.json"))?
            .map(|data| serde_json::from_slice::<Value>(&data))
            .transpose()?
            .unwrap_or(Value::Null)
    };
    let mut packages: Vec<_> = snapshot
        .as_array()
        .or_else(|| snapshot["packages"].as_array())
        .into_iter()
        .flatten()
        .collect();
    if options.locked && !options.no_dev {
        packages.extend(
            snapshot["packages-dev"]
                .as_array()
                .ok_or("lock file has no require-dev information")?,
        );
    } else if !options.locked {
        packages.retain(|package| {
            package["type"] == "metapackage"
                || package["name"].as_str().is_some_and(|name| {
                    install::valid_package_name(name)
                        && vendor.join(name.to_ascii_lowercase()).exists()
                })
        });
        if options.no_dev {
            packages = show::production_packages(&manifest, &packages);
        }
    }
    let direct: HashSet<_> = ["require", "require-dev"]
        .into_iter()
        .filter_map(|key| manifest[key].as_object())
        .flat_map(|links| links.keys())
        .map(|name| name.to_ascii_lowercase())
        .collect();
    if packages.is_empty()
        && direct
            .iter()
            .any(|name| !super::lockfile::is_platform(name))
    {
        eprintln!("No dependencies installed. Try running composer install or update.");
    }
    let detail = filter.is_some_and(|filter| !filter.contains('*'));
    let pattern = filter.map(update::package_pattern).transpose()?;
    let mut selected = BTreeMap::new();
    for package in packages {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        if pattern
            .as_ref()
            .is_some_and(|pattern| !pattern.is_match(name))
        {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if options.direct && !direct.contains(&key) {
            if detail {
                return Err(format!("Package \"{name}\" is installed but not a direct dependent of the root package.").into());
            }
            continue;
        }
        selected.insert(key, package);
    }
    if selected.is_empty() {
        if detail {
            return Err(format!("Package \"{}\" not found.", filter.unwrap_or_default()).into());
        }
        if options.json {
            println!("[]");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let ignored = |name: &str| options.ignore.iter().any(|pattern| pattern.is_match(name));
    let names: Vec<_> = selected
        .keys()
        .filter(|name| detail || !ignored(name))
        .map(String::as_str)
        .collect();
    let minimum = manifest["minimum-stability"]
        .as_str()
        .and_then(update::stability_name)
        .unwrap_or_default();
    let flags = update::stability_flags(&manifest, minimum)?;
    let policy = Policy::new(&manifest, true);
    let repositories = if names.is_empty() {
        Vec::new()
    } else {
        repository::load(
            root,
            &bytes,
            &manifest,
            options.no_cache,
            minimum,
            &flags,
            repository::Selection::Latest(&names),
            &policy,
        )?
        .0
    };
    let candidates = index_candidates(&repositories, &names);
    let platform = platform_install::Platform::for_locked(
        &manifest,
        &json!({"platform-overrides": manifest["config"]["platform"]}),
        std::iter::empty(),
    );
    let cooldown = cooldown::Blocking::for_lookup(&manifest, options.period.as_deref())?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let mut rows = Vec::new();
    let mut strict_failure = false;
    for (key, package) in &selected {
        let current = normalized(package).ok_or("invalid installed package version")?;
        let minimum = flags.get(key).copied().unwrap_or(minimum);
        let preferred = if manifest["prefer-stable"] == true {
            update::version_stability(&current)
        } else {
            minimum
        };
        let lookup = if detail || !ignored(key) {
            lookup(
                package,
                &current,
                candidates
                    .get(key.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                minimum,
                preferred,
                &options,
                &platform,
                cooldown.as_ref(),
            )?
        } else {
            Lookup::default()
        };
        let latest = lookup.latest;
        let installed = full_version(package);
        let changed = latest.is_some_and(|latest| full_version(latest) != installed);
        let abandoned = latest.is_some_and(is_abandoned);
        let up_to_date =
            latest.is_some_and(|_| !changed && !abandoned) || (latest.is_none() && options.major);
        if detail {
            print_detail(package, &vendor, &lookup, &options, now)?;
            return Ok(ExitCode::from(u8::from(
                options.strict && options.only_outdated && changed && !abandoned,
            )));
        }
        if options.only_outdated && (ignored(key) || (up_to_date && lookup.withheld.is_none())) {
            continue;
        }
        strict_failure |= !up_to_date;
        rows.push(Row::new(
            package,
            direct.contains(key),
            lookup,
            changed,
            now,
        ));
    }
    if options.age {
        rows.sort_by_key(|row| row.release.as_ref().map(|(date, _)| *date));
    }
    if options.json {
        let section = if options.locked {
            "locked"
        } else {
            "installed"
        };
        let rows = rows.iter().map(Row::json).collect::<Result<Vec<_>>>()?;
        let mut stdout = io::stdout().lock();
        stdout.write_all(
            &Json::Object(IndexMap::from([(section.into(), Json::List(rows))]))
                .to_pretty_bytes()?,
        )?;
    } else {
        print_rows(&rows, &options, cooldown.is_some());
    }
    Ok(ExitCode::from(u8::from(options.strict && strict_failure)))
}

struct Candidate<'a> {
    package: &'a Value,
    publication_source: Option<&'a str>,
}

fn index_candidates<'a>(
    repositories: &'a [repository::Repository<'_>],
    names: &[&str],
) -> HashMap<&'a str, Vec<Candidate<'a>>> {
    let selected: HashSet<_> = names.iter().copied().collect();
    let mut claimed = HashSet::new();
    let mut candidates = HashMap::<_, Vec<_>>::new();
    for repository in repositories {
        let mut found = HashSet::new();
        for package in &repository.packages {
            let Some(name) = package["name"].as_str() else {
                continue;
            };
            if selected.contains(name) && !claimed.contains(name) && repository.admits(name) {
                if repository.canonical {
                    found.insert(name);
                }
                candidates.entry(name).or_default().push(Candidate {
                    package,
                    publication_source: repository.required_publication_source.as_deref(),
                });
            }
        }
        claimed.extend(found);
    }
    candidates
}

#[derive(Default)]
struct Lookup<'a> {
    latest: Option<&'a Value>,
    withheld: Option<(&'a Value, i64)>,
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep lookup inputs and repository policy explicit"
)]
fn lookup<'a>(
    installed: &'a Value,
    current: &str,
    entries: &[Candidate<'a>],
    minimum: u8,
    preferred: u8,
    options: &Options,
    platform: &platform_install::Platform,
    cooldown: Option<&cooldown::Blocking<'_>>,
) -> Result<Lookup<'a>> {
    if current.starts_with("dev-") && options.major {
        return Ok(Lookup::default());
    }
    let range = lookup_range(current, options);
    let mut versions = Vec::new();
    for entry in entries {
        let Some(mut normalized) = normalized(entry.package) else {
            continue;
        };
        let stability = update::version_stability(&normalized);
        if stability > minimum {
            continue;
        }
        if let Some(range) = &range
            && !range.intersects(&Constraint::exact(normalized.clone()))
        {
            let Some(alias) = version::branch_alias(
                &entry.package["extra"],
                entry.package["default-branch"] == true,
                entry.package["version"].as_str().unwrap_or_default(),
            )
            .and_then(|alias| version::normalize(&alias)) else {
                continue;
            };
            if !range.intersects(&Constraint::exact(alias.clone())) {
                continue;
            }
            normalized = alias;
        }
        versions.push((
            if stability <= preferred { 0 } else { stability },
            normalized,
            entry,
        ));
    }
    versions.sort_by(|(left_stability, left, _), (right_stability, right, _)| {
        left_stability
            .cmp(right_stability)
            .then_with(|| compare(right, left))
    });
    let mut selected = Lookup::default();
    let mut rejected = false;
    let mut withheld = Vec::new();
    let mut current_withheld = false;
    for (_, normalized, entry) in versions {
        let package = entry.package;
        let name = package["name"].as_str().unwrap_or_default();
        if let Some(cooldown) = cooldown
            && let Some(remaining) = cooldown.remaining(
                name,
                &normalized,
                &Constraint::exact(normalized.clone()),
                package,
                entry.publication_source,
            )?
        {
            current_withheld |= normalized == current;
            withheld.push((remaining, normalized, package));
            continue;
        }
        if selected.latest.is_some() {
            continue;
        }
        let failures =
            !options.ignore_platform
                && package["require"].as_object().into_iter().flatten().any(
                    |(name, requirement)| {
                        requirement.as_str().is_some_and(|requirement| {
                            platform
                                .failure(
                                    name,
                                    if requirement == "self.version" {
                                        &normalized
                                    } else {
                                        requirement
                                    },
                                    &options.platform,
                                )
                                .is_some()
                        })
                    },
                );
        if failures {
            rejected = true;
        } else {
            selected.latest = Some(package);
            if cooldown.is_none() {
                break;
            }
        }
    }
    if (rejected && selected.latest.is_none())
        || (current_withheld
            && selected
                .latest
                .and_then(normalized)
                .is_none_or(|latest| compare(&latest, current).is_lt()))
    {
        selected.latest = Some(installed);
    }
    let baseline = selected
        .latest
        .and_then(normalized)
        .unwrap_or_else(|| current.to_owned());
    selected.withheld = withheld
        .into_iter()
        .filter(|(_, version, _)| {
            !current.starts_with("dev-")
                && compare(version, &baseline).is_gt()
                && compare(version, current).is_gt()
        })
        .min_by_key(|(remaining, _, _)| *remaining)
        .map(|(remaining, _, package)| (package, remaining));
    Ok(selected)
}

fn lookup_range(current: &str, options: &Options) -> Option<Constraint> {
    if current.starts_with("dev-") {
        return Some(Constraint::exact(current.into()));
    }
    if options.patch {
        let mut prefix = current.trim_end_matches(".0").to_owned();
        let needed = if prefix.starts_with('0') { 4 } else { 3 };
        while prefix.split('.').count() < needed {
            prefix.push_str(".0");
        }
        return Constraint::parse(&format!("~{prefix}"));
    }
    if options.minor {
        return Constraint::parse(&format!("^{current}"));
    }
    if options.major {
        let mut parts = current.split('.').peekable();
        let mut lower = String::new();
        while let Some(part) = parts.next() {
            if part == "0" && parts.clone().count() > 1 {
                lower.push_str("0.");
            } else {
                let next = part.parse::<u64>().ok()?.checked_add(1)?;
                lower.push_str(&next.to_string());
                return Constraint::parse(&format!(">={lower},<9999999-dev"));
            }
        }
    }
    None
}

fn normalized(package: &Value) -> Option<String> {
    package["version_normalized"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| package["version"].as_str().and_then(version::normalize))
}

fn compare(a: &str, b: &str) -> Ordering {
    php_engine::builtins::funcs::version_cmp(a.as_bytes(), b.as_bytes()).cmp(&0)
}

fn full_version(package: &Value) -> String {
    show::full_version_for(package, package["version"].as_str().unwrap_or_default())
}

fn is_abandoned(package: &Value) -> bool {
    package["abandoned"] == true || package["abandoned"].is_string()
}

struct Row<'a> {
    package: &'a Value,
    direct: bool,
    name: &'a str,
    installed: String,
    latest: String,
    status: &'static str,
    release: Option<(i64, String)>,
    age: String,
    latest_release: String,
    abandoned: Value,
    warning: Option<String>,
    withheld: Option<(String, i64)>,
}

impl<'a> Row<'a> {
    fn new(package: &'a Value, direct: bool, lookup: Lookup<'a>, changed: bool, now: i64) -> Self {
        let name = package["name"].as_str().unwrap_or_default();
        let cooled = lookup.withheld.is_some() && !changed;
        let shown = if cooled {
            lookup.withheld.map(|(package, _)| package)
        } else {
            lookup.latest
        };
        let status = if cooled {
            "cooldown"
        } else if changed {
            let current = normalized(package).unwrap_or_default();
            let range = if current.starts_with("dev-") {
                Constraint::exact(current)
            } else {
                Constraint::parse(&format!("^{current}"))
                    .unwrap_or_else(|| Constraint::exact(current))
            };
            if shown
                .and_then(normalized)
                .is_some_and(|candidate| range.intersects(&Constraint::exact(candidate)))
            {
                "semver-safe-update"
            } else {
                "update-possible"
            }
        } else {
            "up-to-date"
        };
        let release = show::release_date(package);
        let age = release
            .as_ref()
            .map(|(time, _)| {
                let relative = relative_time(*time, now);
                if relative.ends_with(" ago") {
                    relative.replace(" ago", " old")
                } else {
                    format!("from {relative}")
                }
            })
            .unwrap_or_default();
        let abandoned = lookup
            .latest
            .filter(|latest| is_abandoned(latest))
            .map(|package| package["abandoned"].clone())
            .unwrap_or(Value::Bool(false));
        let warning = (abandoned != false).then(|| {
            format!(
                "Package {name} is abandoned, you should avoid using it. {}.",
                abandoned.as_str().map_or_else(
                    || "No replacement was suggested".into(),
                    |name| format!("Use {name} instead")
                )
            )
        });
        Self {
            package,
            direct,
            name,
            installed: full_version(package),
            latest: shown
                .map(full_version)
                .unwrap_or_else(|| "[none matched]".into()),
            status,
            release,
            age,
            latest_release: shown
                .and_then(show::release_date)
                .map(|(_, date)| date)
                .unwrap_or_default(),
            abandoned,
            warning,
            withheld: lookup
                .withheld
                .map(|(package, remaining)| (full_version(package), remaining)),
        }
    }

    fn json(&self) -> Result<Json> {
        let date = self.release.as_ref().map_or("", |(_, date)| date.as_str());
        let source = self.package["support"]["source"]
            .as_str()
            .filter(|url| !url.is_empty())
            .map_or(&self.package["source"]["url"], |_| {
                &self.package["support"]["source"]
            });
        let mut fields = IndexMap::new();
        for (name, value) in [
            ("name", json!(self.name)),
            ("direct-dependency", json!(self.direct)),
            ("homepage", self.package["homepage"].clone()),
            ("source", source.clone()),
            ("version", json!(self.installed)),
            ("release-age", json!(self.age)),
            ("release-date", json!(date)),
            ("latest", json!(self.latest)),
        ] {
            fields.insert(name.into(), serde_json::from_value(value)?);
        }
        if self.latest != "[none matched]" {
            fields.insert(
                "latest-release-date".into(),
                Json::Text(self.latest_release.clone()),
            );
        }
        fields.insert("latest-status".into(), Json::Text(self.status.into()));
        if let Some((version, remaining)) = &self.withheld {
            if self.status != "cooldown" {
                fields.insert("cooldown-latest".into(), Json::Text(version.clone()));
            }
            fields.insert(
                "cooldown-available-in".into(),
                Json::Text(cooldown::available_in(*remaining)),
            );
        }
        fields.insert(
            "description".into(),
            serde_json::from_value(self.package["description"].clone())?,
        );
        if let Some(warning) = &self.warning {
            fields.insert("warning".into(), Json::Text(warning.clone()));
        }
        fields.insert(
            "abandoned".into(),
            serde_json::from_value(self.abandoned.clone())?,
        );
        Ok(Json::Object(fields))
    }

    fn latest_text(&self) -> String {
        let pretty = self.latest.trim_start_matches('v');
        if let Some((withheld, remaining)) = &self.withheld {
            let remaining = short_duration(*remaining);
            if self.status == "cooldown" {
                format!("{pretty} ({remaining} left)")
            } else {
                format!(
                    "{pretty} ({} in {remaining})",
                    withheld.trim_start_matches('v')
                )
            }
        } else {
            pretty.to_owned()
        }
    }
}

fn short_duration(seconds: i64) -> String {
    let (days, hours, minutes) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    match (days, hours, minutes) {
        (0, 0, 0) => "<1m".into(),
        (0, 0, _) => format!("{minutes}m"),
        (0, _, _) => format!("{hours}h"),
        (_, 0, _) => format!("{days}d"),
        _ => format!("{days}d {hours}h"),
    }
}

fn print_rows(rows: &[Row<'_>], options: &Options, cooldown: bool) {
    let terminal = env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(80)
        .max(80);
    if !rows.is_empty() {
        eprintln!(
            "Legend:\n! patch or minor release available - update recommended\n~ major release available - update possible"
        );
        if cooldown {
            eprintln!("c newer release still in the cooldown period - not installable yet");
        }
        if !options.only_outdated {
            eprintln!("= up to date version");
        }
    }
    let name = rows.iter().map(|row| row.name.len()).max().unwrap_or(0);
    let version = rows
        .iter()
        .map(|row| row.installed.trim_start_matches('v').len())
        .max()
        .unwrap_or(0);
    let latest = rows
        .iter()
        .map(|row| row.latest_text().len())
        .max()
        .unwrap_or(0);
    let age = if options.age {
        rows.iter().map(|row| row.age.len()).max().unwrap_or(0)
    } else {
        0
    };
    let write_version = name + version + 3 <= terminal;
    let write_latest = name + version + latest + 3 <= terminal;
    let write_age = options.age && name + version + latest + age + 3 <= terminal;
    let write_description = name + version + latest + age + 24 <= terminal;
    let latest = latest + usize::from(write_latest) * 2;
    let print = |row: &Row<'_>| {
        let name = if write_version || write_latest || write_age || write_description {
            name
        } else {
            0
        };
        print!("{:name$}", row.name);
        if write_version {
            let width = if write_latest || write_age || write_description {
                version
            } else {
                0
            };
            print!(" {:width$}", row.installed.trim_start_matches('v'));
        }
        if write_latest {
            let symbol = match row.status {
                "semver-safe-update" => '!',
                "update-possible" => '~',
                "cooldown" => 'c',
                _ => '=',
            };
            let display = format!("{symbol} {}", row.latest_text());
            let width = if write_age || write_description {
                latest
            } else {
                0
            };
            print!(" {display:width$}");
            if write_age {
                let width = if write_description { age } else { 0 };
                print!(" {:width$}", row.age);
            }
        }
        if write_description && let Some(description) = row.package["description"].as_str() {
            let first = description
                .split(['\r', '\n'])
                .find(|line| !line.is_empty())
                .unwrap_or_default();
            let remaining = terminal
                .saturating_sub(name + version + age + 4 + if write_latest { latest } else { 0 });
            print!(" {}", truncate(first, remaining));
        }
        println!();
        if let Some(warning) = &row.warning {
            println!("{warning}");
        }
    };
    if options.direct {
        if rows.is_empty() {
            eprintln!("All your direct dependencies are up to date");
        }
        for row in rows {
            print(row);
        }
    } else {
        for (direct, title) in [
            (true, "Direct dependencies required in composer.json:"),
            (
                false,
                "Transitive dependencies not required in composer.json:",
            ),
        ] {
            eprintln!("\n{title}");
            if rows.iter().any(|row| row.direct == direct) {
                for row in rows.iter().filter(|row| row.direct == direct) {
                    print(row);
                }
            } else {
                eprintln!("Everything up to date");
            }
        }
    }
}

fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.into();
    }
    let mut remaining = width.saturating_sub(3);
    text.chars()
        .take_while(|&character| {
            let width = character.width().unwrap_or(0);
            if width > remaining {
                return false;
            }
            remaining -= width;
            true
        })
        .chain("...".chars().take(width))
        .collect()
}

fn relative_time(released: i64, now: i64) -> String {
    if now.div_euclid(86_400) == released.div_euclid(86_400) {
        return "today".into();
    }
    let days = now.abs_diff(released) / 86_400;
    match days {
        0..=6 => "this week".into(),
        7..=13 => "last week".into(),
        _ => {
            let date = |timestamp: i64| {
                parse_and_format_utc(format!("@{timestamp}").as_bytes(), b"Y-m-d", now)
                    .and_then(|(_, _, text)| String::from_utf8(text).ok())
                    .and_then(|text| {
                        let mut parts = text.split('-').map(|part| part.parse::<i64>().ok());
                        Some((parts.next()??, parts.next()??, parts.next()??))
                    })
            };
            let months = match (date(now.min(released)), date(now.max(released))) {
                (Some((first_y, first_m, first_d)), Some((last_y, last_m, last_d))) => {
                    (last_y - first_y) * 12 + last_m - first_m - i64::from(last_d < first_d)
                }
                _ => (days / 30) as i64,
            };
            let (count, unit) = if months >= 12 {
                (months / 12, "year")
            } else if months >= 1 || days >= 31 {
                (months.max(1), "month")
            } else {
                ((days / 7) as i64, "week")
            };
            format!("{count} {unit}{} ago", if count > 1 { "s" } else { "" })
        }
    }
}

fn print_detail(
    package: &Value,
    vendor: &Path,
    lookup: &Lookup<'_>,
    options: &Options,
    now: i64,
) -> Result<()> {
    let latest = lookup.latest;
    let update_available =
        latest.is_some_and(|latest| full_version(latest) != full_version(package));
    let path = show::package_path(package, vendor);
    let mut text = None;
    let mut data = options
        .json
        .then(|| show::detail_json(package, path.clone()));
    if let Some((withheld, remaining)) = lookup.withheld
        && !update_available
    {
        let version = withheld["version"].as_str().unwrap_or_default();
        let remaining = cooldown::available_in(remaining);
        text = Some(format!(
            "{version} (still in the cooldown period, {remaining} left)"
        ));
        if let Some(data) = &mut data {
            data["latest"] = json!(version);
            data["latest-status"] = json!("cooldown");
            data["cooldown-available-in"] = json!(remaining);
        }
    } else if let Some(latest) = latest {
        let version = latest["version"].as_str().unwrap_or_default();
        let release = show::release_date(latest)
            .map(|(time, date)| {
                let date = date.split_once('T').map_or(date.as_str(), |(date, _)| date);
                format!(" released {date}, {}", relative_time(time, now))
            })
            .unwrap_or_default();
        let mut display = format!("{version}{release}");
        if let Some((withheld, remaining)) = lookup.withheld {
            let pretty = withheld["version"].as_str().unwrap_or_default();
            let remaining = cooldown::available_in(remaining);
            display.push_str(&format!(
                "\ncooldown : {pretty} (still in the cooldown period, {remaining} left)"
            ));
        }
        text = Some(display);
        if let Some(data) = &mut data {
            data["latest"] = json!(version);
            if let Some((withheld, remaining)) = lookup.withheld {
                data["cooldown-latest"] = withheld["version"].clone();
                data["cooldown-available-in"] = json!(cooldown::available_in(remaining));
            }
        }
    }
    if let Some(mut data) = data {
        let latest = latest.unwrap_or(package);
        if is_abandoned(latest) {
            data["replacement"] = json!(latest["abandoned"].as_str());
        } else if let Some(fields) = data.as_object_mut() {
            fields.remove("replacement");
        }
        show::print_json(&data)?;
    } else {
        show::print_package(package, path, text.as_deref(), latest.unwrap_or(package));
    }
    Ok(())
}
