use std::borrow::Borrow;
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Value, json};

use super::{
    Result, advisory::ignores_package, constraint::Constraint, cooldown, install, repository,
    update, version,
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Format {
    Json,
    Plain,
    #[default]
    Summary,
    Table,
}

impl Format {
    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "json" => Ok(Self::Json),
            "plain" => Ok(Self::Plain),
            "summary" => Ok(Self::Summary),
            "table" => Ok(Self::Table),
            _ => Err(format!("invalid audit format: {value}").into()),
        }
    }

    pub(super) fn parse_installer(value: &str) -> Result<Self> {
        Self::parse(value)
            .map_err(|_| "--audit-format must be one of table, plain, json, summary.".into())
    }
}

#[derive(Default)]
pub(super) struct Installer {
    pub(super) enabled: bool,
    pub(super) format: Format,
    pub(super) fail_on_findings: bool,
}

impl Installer {
    pub(super) fn for_update(&mut self, skip: bool) -> Result<()> {
        if self.fail_on_findings {
            return Err("The \"--audit\" option does not exist.".into());
        }
        self.enabled = !skip
            && !env::var_os("COMPOSER_NO_AUDIT")
                .is_some_and(|value| !value.is_empty() && value != "0");
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Keep audit policy and output settings explicit"
    )]
    pub(super) fn run<T: Borrow<Value>>(
        &self,
        root: &Path,
        source: &[u8],
        manifest: &Value,
        packages: impl IntoIterator<Item = T>,
        target: &'static str,
        no_cache: bool,
        verbose: bool,
    ) -> Result<ExitCode> {
        if !self.enabled {
            return Ok(ExitCode::SUCCESS);
        }
        let packages: Vec<_> = packages.into_iter().collect();
        if packages.is_empty() {
            eprintln!("No {target} packages - skipping audit.");
            return Ok(ExitCode::SUCCESS);
        }
        let result = check(
            root,
            source,
            manifest,
            packages.iter().map(Borrow::borrow).collect(),
            &ReportOptions {
                format: self.format,
                no_cache,
                ..Default::default()
            },
        );
        match result {
            Ok(failed) if self.fail_on_findings && failed => Ok(ExitCode::from(5)),
            Ok(_) => Ok(ExitCode::SUCCESS),
            Err(error) if repository::is_transport_error(error.as_ref()) => {
                eprintln!("Failed to audit {target} packages.");
                if verbose {
                    eprintln!("{error}");
                }
                Ok(ExitCode::SUCCESS)
            }
            Err(error) => Err(error),
        }
    }
}

#[derive(Default)]
struct ReportOptions<'a> {
    format: Format,
    no_cache: bool,
    abandoned: Option<&'a str>,
    ignore_severity: &'a [String],
    ignore_unreachable: bool,
}

pub(super) fn installed_entries(snapshot: &Value) -> impl Iterator<Item = &Value> {
    snapshot
        .as_array()
        .or_else(|| snapshot["packages"].as_array())
        .into_iter()
        .flatten()
}

pub(super) fn locked_entries(lock: &Value) -> impl Iterator<Item = &Value> {
    ["packages", "packages-dev"]
        .into_iter()
        .flat_map(|section| lock[section].as_array().into_iter().flatten())
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut format = Format::Table;
    let mut abandoned = None;
    let mut ignore_severity = Vec::new();
    let (mut locked, mut no_dev, mut direct, mut no_cache, mut ignore_unreachable) =
        (false, false, false, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer audit [--locked] [--no-dev] [--direct] [--format table|plain|json|summary]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("--locked") => locked = true,
            Some("--no-dev") => no_dev = true,
            Some("--direct" | "-D") => direct = true,
            Some("--no-cache") => no_cache = true,
            Some("--ignore-unreachable") => ignore_unreachable = true,
            Some("--no-ansi" | "--no-interaction" | "-n" | "--no-plugins" | "--no-scripts") => {}
            Some("-d" | "--working-dir") => {
                directory = args.next().ok_or("missing working directory")?.into()
            }
            Some(value) if value.starts_with("--working-dir=") => {
                directory = value["--working-dir=".len()..].into()
            }
            Some("--format" | "-f") => format = Format::parse(&argument(&mut args)?)?,
            Some(value) if value.starts_with("--format=") => {
                format = Format::parse(&value["--format=".len()..])?
            }
            Some("--abandoned") => abandoned = Some(argument(&mut args)?),
            Some(value) if value.starts_with("--abandoned=") => {
                abandoned = Some(value["--abandoned=".len()..].into())
            }
            Some("--ignore-severity") => ignore_severity.push(argument(&mut args)?),
            Some(value) if value.starts_with("--ignore-severity=") => {
                ignore_severity.push(value["--ignore-severity=".len()..].into())
            }
            _ => return Err(format!("unsupported audit option: {}", arg.to_string_lossy()).into()),
        }
    }
    no_dev |= env::var_os("COMPOSER_NO_DEV").is_some_and(|value| !value.is_empty() && value != "0");
    let cwd = directory.canonicalize()?;
    let path = super::manifest_path(&cwd);
    let source = fs::read(&path)?;
    let manifest = install::json_from_bytes(&path, &source)?;
    let snapshot;
    let mut packages: Vec<_> = if locked {
        snapshot = install::read_json(&super::lockfile::path_for_manifest(&path))
            .map_err(|error| format!("Valid composer.json and composer.lock files are required to run this command with --locked ({error})"))?;
        let mut packages = snapshot["packages"]
            .as_array()
            .ok_or("invalid lock packages")?
            .iter()
            .collect::<Vec<_>>();
        if !no_dev {
            packages.extend(
                snapshot["packages-dev"]
                    .as_array()
                    .ok_or("The lock file does not contain require-dev information")?,
            );
        }
        packages
    } else {
        let file = cwd
            .join(install::vendor_directory(&manifest)?)
            .join("composer/installed.json");
        snapshot = update::read_optional(&file)?
            .map(|bytes| serde_json::from_slice::<Value>(&bytes))
            .transpose()?
            .unwrap_or(Value::Null);
        let dev: HashSet<_> = snapshot["dev-package-names"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        installed_entries(&snapshot)
            .filter(|package| {
                !no_dev
                    || package["name"]
                        .as_str()
                        .is_none_or(|name| !dev.contains(name))
            })
            .collect()
    };
    let root_requirements: HashSet<_> = ["require", "require-dev"]
        .into_iter()
        .take(if no_dev { 1 } else { 2 })
        .flat_map(|key| {
            manifest[key]
                .as_object()
                .into_iter()
                .flat_map(|links| links.keys())
        })
        .map(String::as_str)
        .collect();
    if packages.is_empty() {
        if !root_requirements.is_empty() {
            eprintln!(
                "No installed packages found. Please run \"composer install\" before running \"audit\" or pass \"--locked\" to audit the lock file."
            );
            return Ok(ExitCode::FAILURE);
        }
        eprintln!("No packages - skipping audit.");
        return Ok(ExitCode::SUCCESS);
    }
    if direct {
        packages.retain(|package| {
            package["name"]
                .as_str()
                .is_some_and(|name| root_requirements.contains(name))
                || ["provide", "replace"].iter().any(|section| {
                    package[*section].as_object().is_some_and(|links| {
                        links
                            .keys()
                            .any(|name| root_requirements.contains(name.as_str()))
                    })
                })
        });
        if packages.is_empty() {
            eprintln!("No direct dependencies - skipping audit.");
            return Ok(ExitCode::SUCCESS);
        }
    }
    let failed = check(
        &cwd,
        &source,
        &manifest,
        packages,
        &ReportOptions {
            format,
            no_cache,
            abandoned: abandoned.as_deref(),
            ignore_severity: &ignore_severity,
            ignore_unreachable,
        },
    )?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn check(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    packages: Vec<&Value>,
    options: &ReportOptions<'_>,
) -> Result<bool> {
    let format = options.format;
    let config = &manifest["config"];
    let policy = &config["policy"];
    let legacy = &config["audit"];
    let configured_abandoned = policy["abandoned"]["audit"]
        .as_str()
        .or_else(|| legacy["abandoned"].as_str());
    let env_abandoned = env::var("COMPOSER_AUDIT_ABANDONED").ok();
    let abandoned_mode = options
        .abandoned
        .or(env_abandoned.as_deref())
        .or(configured_abandoned)
        .unwrap_or(if policy["abandoned"] == false {
            "ignore"
        } else {
            "fail"
        });
    if !matches!(abandoned_mode, "ignore" | "report" | "fail") {
        return Err("--abandoned must be one of ignore, report, fail.".into());
    }
    let ignore_unreachable = options.ignore_unreachable
        || match &policy["ignore-unreachable"] {
            Value::Bool(value) => *value,
            Value::Array(scopes) => scopes.iter().any(|scope| scope == "audit"),
            _ => legacy["ignore-unreachable"] == true,
        };
    let mut versions = BTreeMap::<&str, Vec<Constraint>>::new();
    let mut advisory_names = std::collections::BTreeSet::new();
    for package in &packages {
        let name = package["name"].as_str().ok_or("package has no name")?;
        let pretty = package["version"]
            .as_str()
            .ok_or("package has no version")?;
        let normalized = version::normalize(pretty)
            .ok_or_else(|| format!("invalid package version: {name} {pretty}"))?;
        if !normalized.starts_with("dev-") && normalized != "9999999-dev" {
            advisory_names.insert(name);
        }
        versions
            .entry(name)
            .or_default()
            .push(Constraint::exact(normalized));
    }
    let cooldown = cooldown::audit(policy, &packages)?;
    let mut audit_lists = BTreeMap::new();
    if policy != false {
        let list_names = policy
            .as_object()
            .into_iter()
            .flat_map(|lists| lists.keys().map(String::as_str))
            .chain(["malware"]);
        for list in list_names.filter(|list| super::advisory::is_filter_list(list)) {
            let config = &policy[list];
            if config == true || config.is_object() || (list == "malware" && config.is_null()) {
                match config["audit"].as_str().unwrap_or("fail") {
                    "fail" => audit_lists.insert(list, true),
                    "report" => audit_lists.insert(list, false),
                    _ => None,
                };
            }
        }
    }
    let report = repository::fetch_audit(
        root,
        source,
        manifest,
        &versions,
        &advisory_names,
        options.no_cache,
        ignore_unreachable,
        &audit_lists,
    )?;
    let mut active = BTreeMap::<String, Vec<Value>>::new();
    let mut ignored = BTreeMap::<String, Vec<Value>>::new();
    let ignore_ids = policy["advisories"]
        .get("ignore-id")
        .unwrap_or(&legacy["ignore"]);
    let ignore_packages = &policy["advisories"]["ignore"];
    let configured_severity = &policy["advisories"]["ignore-severity"];
    for (name, advisories) in report.entries {
        let Some(locked_versions) = versions.get(name.as_str()) else {
            continue;
        };
        for advisory in advisories {
            let text = advisory["affectedVersions"]
                .as_str()
                .ok_or("advisory has no affected version range")?;
            let Some(range) = Constraint::parse(text) else {
                continue;
            };
            if !locked_versions
                .iter()
                .any(|locked| locked.intersects(&range))
            {
                continue;
            }
            let id = advisory["advisoryId"]
                .as_str()
                .ok_or("advisory has no ID")?;
            let mut reason = ignore_rule(ignore_packages, &name)
                .or_else(|| ignore_rule(ignore_ids, &name))
                .or_else(|| ignore_rule(ignore_ids, id));
            if let Some(severity) = advisory["severity"].as_str()
                && let Some(rule) = ignore_rule(configured_severity, severity).or_else(|| {
                    options
                        .ignore_severity
                        .iter()
                        .any(|ignored| ignored == severity)
                        .then_some(None)
                })
            {
                reason = Some(rule.or_else(|| Some(format!("{severity} severity is ignored"))));
            }
            for identifier in advisory["cve"].as_str().into_iter().chain(
                advisory["sources"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|source| source["remoteId"].as_str()),
            ) {
                if let Some(override_reason) = ignore_rule(ignore_ids, identifier) {
                    reason = Some(override_reason);
                }
            }
            let mut record = audit_record(&name, &advisory, id, text);
            if let Some(reason) = reason {
                if record.get("title").is_some() {
                    record["ignoreReason"] = json!(reason);
                }
                ignored.entry(name.clone()).or_default().push(record);
            } else {
                active.entry(name.clone()).or_default().push(record);
            }
        }
    }
    let mut abandoned = indexmap::IndexMap::new();
    if abandoned_mode != "ignore" {
        for package in packages {
            let name = package["name"].as_str().expect("validated package name");
            if ignore_rule(&policy["abandoned"]["ignore"], name).is_none()
                && (package["abandoned"] == true || package["abandoned"].is_string())
            {
                abandoned.insert(name, package["abandoned"].as_str());
            }
        }
    }
    let mut filters = BTreeMap::<String, Vec<Value>>::new();
    let mut failed_filter = false;
    for record in report.filters {
        let name = record["packageName"]
            .as_str()
            .expect("validated filter package");
        let list = record["listName"].as_str().expect("validated filter list");
        let Some(affected) = record["constraint"].as_str().and_then(Constraint::parse) else {
            continue;
        };
        let config = &policy[list];
        if list == "malware"
            && config["ignore-source"]
                .as_array()
                .is_some_and(|sources| sources.contains(&record["source"]))
        {
            continue;
        }
        if versions.get(name).is_some_and(|versions| {
            versions.iter().any(|version| {
                version.intersects(&affected)
                    && !ignores_package(&config["ignore"], name, version, "on-audit")
            })
        }) {
            failed_filter |= audit_lists[list];
            filters.entry(name.to_owned()).or_default().push(record);
        }
    }
    let failed = !active.is_empty()
        || (abandoned_mode == "fail" && !abandoned.is_empty())
        || failed_filter
        || cooldown.fails();
    if format == Format::Json {
        let out = io::stdout().lock();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut serializer = serde_json::Serializer::with_formatter(out, formatter);
        let mut data = (&mut serializer).serialize_map(None)?;
        data.serialize_entry("advisories", &map_or_empty(&active))?;
        if !ignored.is_empty() {
            data.serialize_entry("ignored-advisories", &ignored)?;
        }
        if !report.unreachable.is_empty() {
            data.serialize_entry("unreachable-repositories", &report.unreachable)?;
        }
        data.serialize_entry("abandoned", &AbandonedOutput(&abandoned))?;
        data.serialize_entry("filter", &map_or_empty(&filters))?;
        data.serialize_entry("cooldown", &cooldown.json())?;
        data.end()?;
        serializer.into_inner().write_all(b"\n")?;
    } else {
        print_report(format, &active, &ignored, &abandoned, &report.unreachable);
        print_filters(format, &filters);
        cooldown.print(format == Format::Summary);
    }
    Ok(failed)
}

fn argument(args: &mut impl Iterator<Item = OsString>) -> Result<String> {
    args.next()
        .ok_or("missing audit option value")?
        .into_string()
        .map_err(|_| "audit option value must be UTF-8".into())
}

fn ignore_rule(list: &Value, key: &str) -> Option<Option<String>> {
    if list
        .as_array()
        .is_some_and(|entries| entries.iter().any(|value| value == key))
    {
        return Some(None);
    }
    let rule = list.get(key)?;
    if rule.is_object() && rule["on-audit"] == false {
        return None;
    }
    Some(
        rule.as_str()
            .or_else(|| rule["reason"].as_str())
            .map(str::to_owned),
    )
}

fn audit_record(name: &str, advisory: &Value, id: &str, affected: &str) -> Value {
    let mut record = json!({"advisoryId": id, "packageName": name, "affectedVersions": affected});
    if let (Some(title), Some(sources), Some(date)) = (
        advisory["title"].as_str(),
        advisory["sources"].as_array(),
        advisory["reportedAt"].as_str(),
    ) {
        record["title"] = json!(title);
        record["sources"] = json!(sources);
        let date = date
            .strip_suffix('Z')
            .map_or_else(|| date.to_owned(), |date| format!("{date}+00:00"));
        record["reportedAt"] = json!(date);
        for field in ["cve", "link", "severity"] {
            record[field] = advisory[field].clone();
        }
    }
    record
}

struct AbandonedOutput<'a>(&'a indexmap::IndexMap<&'a str, Option<&'a str>>);

impl Serialize for AbandonedOutput<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        if self.0.is_empty() {
            serializer.collect_seq(std::iter::empty::<()>())
        } else {
            serializer.collect_map(self.0)
        }
    }
}

fn map_or_empty<K: Serialize + Ord, V: Serialize>(map: &BTreeMap<K, V>) -> Value {
    if map.is_empty() {
        json!([])
    } else {
        json!(map)
    }
}

fn print_report(
    format: Format,
    active: &BTreeMap<String, Vec<Value>>,
    ignored: &BTreeMap<String, Vec<Value>>,
    abandoned: &indexmap::IndexMap<&str, Option<&str>>,
    unreachable: &[String],
) {
    if active.is_empty() && ignored.is_empty() {
        println!("No security vulnerability advisories found.");
    } else {
        for (group, qualifier) in [(ignored, "ignored "), (active, "")] {
            if group.is_empty() {
                continue;
            }
            let count = group.values().map(Vec::len).sum::<usize>();
            let advisories = if count == 1 { "advisory" } else { "advisories" };
            let package = if group.len() == 1 {
                "package"
            } else {
                "packages"
            };
            let punctuation = if format == Format::Summary { "." } else { ":" };
            println!(
                "Found {count} {qualifier}security vulnerability {advisories} affecting {} {package}{punctuation}",
                group.len()
            );
            if format != Format::Summary {
                for (index, record) in group.values().flatten().enumerate() {
                    if index != 0 && format == Format::Plain {
                        println!("--------");
                    }
                    let full = record.get("title").is_some();
                    let mut fields = vec![("Package", "packageName")];
                    if full {
                        fields.push(("Severity", "severity"));
                    }
                    fields.push(("Advisory ID", "advisoryId"));
                    if full {
                        fields.extend([("CVE", "cve"), ("Title", "title"), ("URL", "link")]);
                    }
                    fields.push(("Affected versions", "affectedVersions"));
                    if full {
                        fields.push(("Reported at", "reportedAt"));
                    }
                    if record.get("ignoreReason").is_some() {
                        fields.push(("Ignore reason", "ignoreReason"));
                    }
                    let data: Vec<_> = fields
                        .into_iter()
                        .map(|(label, key)| {
                            [
                                label,
                                record[key].as_str().unwrap_or(match key {
                                    "ignoreReason" => "None specified",
                                    "cve" => "NO CVE",
                                    _ => "",
                                }),
                            ]
                        })
                        .collect();
                    if format == Format::Table {
                        print_table(&data, false);
                    } else {
                        for [label, value] in data {
                            println!("{label}: {value}");
                        }
                    }
                }
            }
        }
        if format == Format::Summary {
            println!("Run \"composer audit\" for a full list of advisories.");
        }
    }
    if !unreachable.is_empty() {
        eprintln!("The following repositories were unreachable:");
        for entry in unreachable {
            eprintln!("  - {entry}");
        }
    }
    if !abandoned.is_empty() && format != Format::Summary {
        let noun = if abandoned.len() == 1 {
            "package"
        } else {
            "packages"
        };
        println!("Found {} abandoned {noun}:", abandoned.len());
        if format == Format::Table {
            let mut table = vec![["Abandoned Package", "Suggested Replacement"]];
            table.extend(
                abandoned
                    .iter()
                    .map(|(name, replacement)| [*name, replacement.unwrap_or("none")]),
            );
            print_table(&table, true);
        } else {
            for (name, replacement) in abandoned {
                if let Some(replacement) = replacement {
                    println!("{name} is abandoned. Use {replacement} instead.");
                } else {
                    println!("{name} is abandoned. No replacement was suggested.");
                }
            }
        }
    }
}

fn print_filters(format: Format, filters: &BTreeMap<String, Vec<Value>>) {
    if filters.is_empty() {
        return;
    }
    let noun = if filters.len() == 1 {
        "package"
    } else {
        "packages"
    };
    let punctuation = if format == Format::Summary { "." } else { ":" };
    println!(
        "Found {} {noun} matching filters{punctuation}",
        filters.len()
    );
    if format == Format::Plain {
        for (name, records) in filters {
            for record in records {
                let list = record["listName"].as_str().unwrap_or_default();
                print!("{name} matched dependency policy \"{list}\"");
                for (label, field) in [("Reason", "reason"), ("URL", "url"), ("Source", "source")] {
                    if let Some(value) = record[field].as_str() {
                        print!(". {label}: {value}");
                    }
                }
                println!(".");
            }
        }
    } else if format == Format::Table {
        let fields = [
            "packageName",
            "constraint",
            "listName",
            "url",
            "reason",
            "id",
            "source",
        ];
        let headers = [
            "Package", "Versions", "List", "URL", "Reason", "ID", "Source",
        ];
        let rows: Vec<_> = filters
            .values()
            .flatten()
            .map(|record| fields.map(|field| record[field].as_str().unwrap_or_default()))
            .collect();
        let widths = std::array::from_fn::<_, 7, _>(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .fold(headers[column].len(), usize::max)
        });
        let border = widths
            .iter()
            .map(|width| "-".repeat(width + 2))
            .collect::<Vec<_>>()
            .join("+");
        println!("+{border}+");
        for (index, row) in std::iter::once(headers).chain(rows).enumerate() {
            for (text, width) in row.into_iter().zip(widths) {
                print!("| {text:width$} ");
            }
            println!("|");
            if index == 0 {
                println!("+{border}+");
            }
        }
        println!("+{border}+");
    }
}

fn print_table(rows: &[[&str; 2]], header: bool) {
    let left = rows
        .iter()
        .map(|row| row[0].chars().count())
        .max()
        .unwrap_or(0);
    let border = format!("+{}+{}+", "-".repeat(left + 2), "-".repeat(82));
    println!("{border}");
    for (index, row) in rows.iter().enumerate() {
        let mut text = row[1].chars();
        let mut label = row[0];
        loop {
            let line: String = text.by_ref().take(80).collect();
            println!("| {label:left$} | {line:80} |");
            if line.chars().count() < 80 || text.as_str().is_empty() {
                break;
            }
            label = "";
        }
        if header && index == 0 {
            println!("{border}");
        }
    }
    println!("{border}");
}
