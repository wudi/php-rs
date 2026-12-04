use std::borrow::{Borrow, Cow};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use curl::easy::{Easy, List};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use url::Url;

use super::{
    Result,
    advisory::{Advisories, Policy, Scope},
    auth::Auth,
    cache,
    constraint::Constraint,
    install::valid_package_name,
    lockfile::{Json, is_platform},
    path_repository, repository_config, search,
    update::version_stability,
    version,
};

pub(super) struct Repository<'a> {
    pub(super) packages: Vec<Cow<'a, Value>>,
    pub(super) canonical: bool,
    pub(super) required_publication_source: Option<String>,
    only: Vec<Regex>,
    exclude: Vec<Regex>,
    lazy: Option<LazyIndex>,
    advisory_api: Option<Url>,
    filter: Option<PolicyFilter>,
}

fn publication_source(address: &str) -> String {
    if let Ok(mut url) = Url::parse(address) {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_query(None);
        url.set_fragment(None);
        return url.to_string().trim_end_matches('/').to_owned();
    }
    address.to_owned()
}

impl Repository<'_> {
    pub(super) fn admits(&self, name: &str) -> bool {
        (self.only.is_empty() || self.only.iter().any(|pattern| pattern.is_match(name)))
            && !self.exclude.iter().any(|pattern| pattern.is_match(name))
    }

    fn find_version(
        self,
        client: &Client,
        name: &str,
        requirement: &Constraint,
    ) -> Result<Option<Value>> {
        if !self.admits(name) {
            return Ok(None);
        }
        let matches = |package: &Value| {
            package["name"]
                .as_str()
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
                && package["version"]
                    .as_str()
                    .and_then(version::normalize)
                    .is_some_and(|version| requirement.intersects(&Constraint::exact(version)))
        };
        if let Some(package) = self.packages.into_iter().find(|package| matches(package)) {
            return Ok(Some(package.into_owned()));
        }
        if let Some(lazy) = self.lazy {
            let mut request = http()?;
            for dev in [false, true] {
                let Some(index) = lazy.request(client, name, dev)? else {
                    continue;
                };
                let response = client.index(&mut request, &index, lazy.cache.as_deref())?;
                if let Some(packages) = response["packages"].get(name)
                    && let Some(package) =
                        expand_versions(packages, response["minified"].as_str(), None)?
                            .into_iter()
                            .find(matches)
                {
                    return Ok(Some(package));
                }
            }
        }
        Ok(None)
    }

    fn default_branch_funding(
        self,
        client: &Client,
        names: &IndexSet<String>,
        funding: &mut IndexMap<String, Value>,
    ) -> Result<()> {
        let selected: HashSet<_> = names
            .iter()
            .filter(|name| self.admits(name))
            .map(String::as_str)
            .collect();
        let mut eager = HashSet::new();
        for package in self.packages {
            let Some(name) = package["name"].as_str().map(str::to_ascii_lowercase) else {
                continue;
            };
            if selected.contains(name.as_str()) {
                eager.insert(name.clone());
                if has_default_branch_funding(&package) {
                    funding.entry(name).or_insert_with(|| package.into_owned());
                }
            }
        }
        if let Some(lazy) = self.lazy {
            let names = names
                .iter()
                .filter(|name| selected.contains(name.as_str()) && !eager.contains(*name))
                .map(String::as_str);
            let (names, requests) = lazy.requests(client, names, lazy.providers.is_none())?;
            for (name, data) in names
                .into_iter()
                .zip(client.includes(&requests, lazy.cache.as_deref())?)
            {
                if let Some(versions) = data["packages"].get(name)
                    && let Some(package) =
                        expand_versions(versions, data["minified"].as_str(), None)?
                            .into_iter()
                            .find(|package| {
                                package["name"]
                                    .as_str()
                                    .is_some_and(|field| field.eq_ignore_ascii_case(name))
                                    && has_default_branch_funding(package)
                            })
                {
                    funding.entry(name.to_owned()).or_insert(package);
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Selection<'a> {
    Resolve,
    Project { only_explicit_repositories: bool },
    Latest(&'a [&'a str]),
    Partial(&'a Value),
    Refresh(&'a Value),
}

impl Selection<'_> {
    fn is_refresh(self) -> bool {
        matches!(self, Self::Refresh(_))
    }
}

struct FilterSource<'a> {
    list: &'a str,
    url: Url,
}

fn filter_sources(manifest: &Value) -> Result<Vec<FilterSource<'_>>> {
    let mut sources = Vec::new();
    for (list, config) in manifest["config"]["policy"]
        .as_object()
        .into_iter()
        .flatten()
    {
        if list == "malware" || !super::advisory::is_filter_list(list) {
            continue;
        }
        for source in config["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|value| value.is_object())
        {
            let kind = source["type"]
                .as_str()
                .ok_or("Source configuration is missing the \"type\" field.")?;
            if kind != "url" {
                return Err(format!(
                    "Unsupported source type \"{kind}\". Only \"url\" is currently supported."
                )
                .into());
            }
            let address = source["url"]
                .as_str()
                .ok_or("Source configuration is missing a string \"url\" field.")?;
            if !address.starts_with("https://") {
                return Err(format!("Source URL for policy list \"{list}\" must start with \"https://\"; got \"{address}\".").into());
            }
            sources.push(FilterSource {
                list,
                url: Url::parse(address)?,
            });
        }
    }
    Ok(sources)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Repository loading shares explicit client, cache and filter context"
)]
pub(super) fn load<'a>(
    root: &Path,
    source: &[u8],
    manifest: &'a Value,
    no_cache: bool,
    minimum: u8,
    flags: &BTreeMap<String, u8>,
    selection: Selection<'_>,
    policy: &Policy,
) -> Result<(Vec<Repository<'a>>, Advisories)> {
    load_with_hooks(
        root, source, manifest, no_cache, minimum, flags, selection, policy, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn load_with_hooks<'a>(
    root: &Path,
    source: &[u8],
    manifest: &'a Value,
    no_cache: bool,
    minimum: u8,
    flags: &BTreeMap<String, u8>,
    selection: Selection<'_>,
    policy: &Policy,
    hook: Option<super::download::DownloadHookClient>,
) -> Result<(Vec<Repository<'a>>, Advisories)> {
    let sources = filter_sources(manifest)?;
    let ordered: Json = serde_json::from_slice(source)?;
    let global = if matches!(
        selection,
        Selection::Project {
            only_explicit_repositories: true
        }
    ) {
        None
    } else {
        repository_config::global(root)?
    };
    let (definitions, packagist_overridden) = definitions(global.as_ref(), &ordered, manifest)?;

    let mut result = Vec::new();
    let mut client = Client::new(root, manifest, no_cache)?;
    client.hook = hook;
    for (definition, ordered) in definitions {
        result.push(load_repository(root, definition, ordered, &client, policy)?);
    }
    if !packagist_overridden
        && (selection.is_refresh()
            || matches!(selection, Selection::Latest(_))
            || requirements(manifest, "require")
                .chain(requirements(manifest, "require-dev"))
                .next()
                .is_some())
    {
        result.push(packagist_repository(root, &client, policy)?);
    }
    let active_sources: Vec<_> = sources
        .iter()
        .filter_map(|source| policy.list_scope(source.list).map(|scope| (source, scope)))
        .collect();
    let mut advisories = Advisories::default();
    if !active_sources.is_empty()
        || result
            .iter()
            .any(|repo| repo.lazy.is_some() || repo.advisory_api.is_some() || repo.filter.is_some())
    {
        load_reachable(
            &client,
            &mut result,
            manifest,
            minimum,
            flags,
            selection,
            policy,
            &active_sources,
            &mut advisories,
        )?;
    }
    Ok((result, advisories))
}

fn load_repository<'a>(
    root: &Path,
    definition: Cow<'a, Value>,
    ordered: Option<&Json>,
    client: &Client,
    policy: &Policy,
) -> Result<Repository<'a>> {
    let (packages, lazy, advisory_api, filter) = match definition["type"].as_str() {
        Some("package") => (Vec::new(), None, None, None),
        Some("path") => (
            path_repository::packages(root, &definition, ordered)?
                .into_iter()
                .map(Cow::Owned)
                .collect(),
            None,
            None,
            None,
        ),
        Some("composer") => {
            let address = definition["url"]
                .as_str()
                .ok_or("Composer repository has no URL")?;
            let index = client.packages(root, address, policy, &definition["filter"])?;
            (
                index.packages.into_iter().map(Cow::Owned).collect(),
                index.lazy,
                index.advisory_api,
                index.filter,
            )
        }
        _ => {
            return Err(
                "native update currently supports package, path and Composer index repositories"
                    .into(),
            );
        }
    };
    let mut repository = Repository {
        packages,
        canonical: definition["canonical"] != false,
        required_publication_source: (definition["type"] == "composer"
            && definition["require-published-time"] != false)
            .then(|| publication_source(definition["url"].as_str().expect("validated URL"))),
        only: package_patterns(&definition, "only")?,
        exclude: package_patterns(&definition, "exclude")?,
        lazy,
        advisory_api,
        filter,
    };
    if definition["type"] == "package" {
        repository.packages = match definition {
            Cow::Borrowed(definition) => match &definition["package"] {
                value @ Value::Object(_) => vec![Cow::Borrowed(value)],
                Value::Array(entries) => entries.iter().map(Cow::Borrowed).collect(),
                _ => return Err("invalid inline package repository".into()),
            },
            Cow::Owned(mut definition) => match definition["package"].take() {
                value @ Value::Object(_) => vec![Cow::Owned(value)],
                Value::Array(entries) => entries.into_iter().map(Cow::Owned).collect(),
                _ => return Err("invalid inline package repository".into()),
            },
        };
    }
    Ok(repository)
}

fn package_patterns(definition: &Value, field: &str) -> Result<Vec<Regex>> {
    definition[field]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let pattern = entry.as_str().ok_or("invalid package name filter")?;
            let pattern = regex::escape(pattern).replace(r"\*", ".*");
            Ok(Regex::new(&format!("(?i)^{pattern}$"))?)
        })
        .collect()
}

fn packagist_repository<'a>(
    root: &Path,
    client: &Client,
    policy: &Policy,
) -> Result<Repository<'a>> {
    let index = client.packages(root, repository_config::PACKAGIST_URL, policy, &Value::Null)?;
    Ok(Repository {
        packages: index.packages.into_iter().map(Cow::Owned).collect(),
        canonical: true,
        required_publication_source: Some("https://repo.packagist.org".into()),
        only: Vec::new(),
        exclude: Vec::new(),
        lazy: index.lazy,
        advisory_api: index.advisory_api,
        filter: index.filter,
    })
}

pub(super) fn find_version(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    name: &str,
    requirement: &Constraint,
    no_cache: bool,
) -> Result<Option<Value>> {
    if !valid_package_name(name) {
        return Ok(None);
    }
    let ordered: Json = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let (definitions, packagist_overridden) = definitions(global.as_ref(), &ordered, manifest)?;
    let client = Client::new(root, manifest, no_cache)?;
    let policy = Policy::new(manifest, true);
    for (definition, ordered) in definitions {
        let repo = load_repository(root, definition, ordered, &client, &policy)?;
        if let Some(candidate) = repo.find_version(&client, name, requirement)? {
            return Ok(Some(candidate));
        }
    }
    if packagist_overridden {
        return Ok(None);
    }
    packagist_repository(root, &client, &policy)?.find_version(&client, name, requirement)
}

pub(super) fn search(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    query: &search::Query,
    no_cache: bool,
) -> Result<Vec<Json>> {
    let ordered = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let (mut repos, overridden) = definitions(global.as_ref(), &ordered, manifest)?;
    if !overridden {
        repos.push((
            Cow::Owned(serde_json::json!({
                "type": "composer", "url": repository_config::PACKAGIST_URL
            })),
            None,
        ));
    }
    let client = Client::new(root, manifest, no_cache)?;
    let search_all = |definitions: &[Definition<'_, '_>]| -> Result<Vec<Json>> {
        let mut results = Vec::new();
        for (definition, ordered) in definitions {
            results.extend(search_one(root, definition, *ordered, &client, query)?);
        }
        Ok(results)
    };
    if repos.len() <= 1 || client.concurrency == 1 {
        return search_all(&repos);
    }
    // Keep repository priority in the output while independent servers respond.
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for chunk in repos.chunks(repos.len().div_ceil(client.concurrency)) {
            let search_all = &search_all;
            workers.push(scope.spawn(move || search_all(chunk).map_err(|error| error.to_string())));
        }
        let mut results = Vec::new();
        for worker in workers {
            results.extend(
                worker
                    .join()
                    .map_err(|_| "repository search worker panicked")??,
            );
        }
        Ok(results)
    })
}

fn search_one(
    root: &Path,
    definition: &Value,
    ordered: Option<&Json>,
    client: &Client,
    query: &search::Query,
) -> Result<Vec<Json>> {
    let mut results = match definition["type"].as_str() {
        Some("package") => match &definition["package"] {
            package @ Value::Object(_) => search::packages([package], query),
            Value::Array(packages) => search::packages(packages, query),
            _ => return Err("invalid inline package repository".into()),
        },
        Some("path") => search::packages(
            &path_repository::packages(root, definition, ordered)?,
            query,
        ),
        Some("composer") => {
            let address = definition["url"]
                .as_str()
                .ok_or("Composer repository has no URL")?;
            client.search_index(root, address, query)?
        }
        _ => {
            return Err(
                "native search supports package, path and Composer index repositories".into(),
            );
        }
    };
    let only = package_patterns(definition, "only")?;
    let exclude = package_patterns(definition, "exclude")?;
    if !only.is_empty() || !exclude.is_empty() {
        results.retain(|row| {
            search::field(row, "name").is_some_and(|name| {
                (only.is_empty() || only.iter().any(|pattern| pattern.is_match(name)))
                    && !exclude.iter().any(|pattern| pattern.is_match(name))
            })
        });
    }
    Ok(results)
}

fn has_default_branch_funding(package: &Value) -> bool {
    package["default-branch"] == true
        && package["funding"]
            .as_array()
            .is_some_and(|options| !options.is_empty())
        && package["version"]
            .as_str()
            .and_then(version::normalize)
            .is_some_and(|normalized| version::is_dev(&normalized))
}

pub(super) fn load_default_branch_funding(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    names: &IndexSet<String>,
    no_cache: bool,
) -> Result<IndexMap<String, Value>> {
    let mut funding = IndexMap::new();
    if names.is_empty() {
        return Ok(funding);
    }
    let ordered = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let (definitions, packagist_overridden) = definitions(global.as_ref(), &ordered, manifest)?;
    let client = Client::new(root, manifest, no_cache)?;
    let policy = Policy::new(manifest, true);
    for (definition, ordered) in definitions {
        load_repository(root, definition, ordered, &client, &policy)?.default_branch_funding(
            &client,
            names,
            &mut funding,
        )?;
    }
    if !packagist_overridden {
        packagist_repository(root, &client, &policy)?.default_branch_funding(
            &client,
            names,
            &mut funding,
        )?;
    }
    Ok(funding)
}

type Definition<'a, 'order> = (Cow<'a, Value>, Option<&'order Json>);

fn definitions<'a, 'order>(
    global: Option<&'order Json>,
    ordered: &'order Json,
    manifest: &'a Value,
) -> Result<(Vec<Definition<'a, 'order>>, bool)> {
    let project = &manifest["repositories"];
    let mut configured = repository_config::defaults();
    repository_config::merge(
        &mut configured,
        global.and_then(|config| config.get("repositories")),
        |_, entry| Ok((Cow::Owned(serde_json::to_value(entry)?), Some(entry))),
    )?;
    repository_config::merge(
        &mut configured,
        ordered.get("repositories"),
        |key, entry| {
            let value = match project {
                Value::Array(entries) => key
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| entries.get(index)),
                _ => project.get(key),
            }
            .ok_or("repository declarations do not match the manifest")?;
            Ok((Cow::Borrowed(value), Some(entry)))
        },
    )?;
    let implicit_packagist = configured
        .get(repository_config::PACKAGIST_NAME)
        .is_some_and(Option::is_none);
    Ok((
        configured.into_values().flatten().collect(),
        !implicit_packagist,
    ))
}

#[derive(Debug)]
struct RequestFailure {
    message: String,
    transport: bool,
}

impl RequestFailure {
    fn transport(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transport: true,
        }
    }

    fn from_error(error: Box<dyn std::error::Error>) -> Self {
        Self {
            message: error.to_string(),
            transport: is_transport_error(error.as_ref()),
        }
    }
}

impl std::fmt::Display for RequestFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RequestFailure {}

pub(super) fn is_transport_error(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<curl::Error>()
        || error
            .downcast_ref::<RequestFailure>()
            .is_some_and(|error| error.transport)
}

#[derive(Default)]
pub(super) struct AuditReport {
    pub(super) entries: BTreeMap<String, Vec<Value>>,
    pub(super) filters: Vec<Value>,
    pub(super) unreachable: Vec<String>,
}

pub(super) fn locked_filters(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    versions: &BTreeMap<&str, Vec<Constraint>>,
    no_cache: bool,
    policy: &Policy,
) -> Result<Advisories> {
    let mut advisories = Advisories::default();
    let ordered: Json = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let (definitions, packagist_overridden) = definitions(global.as_ref(), &ordered, manifest)?;
    let client = Client::new(root, manifest, no_cache)?;
    let sources = filter_sources(manifest)?;
    let active_sources: Vec<_> = sources
        .iter()
        .filter_map(|source| {
            policy
                .list_scope(source.list)
                .filter(|scope| scope.install)
                .map(|scope| (source, scope))
        })
        .collect();
    let mut unreachable = client.blocking_sources(
        &active_sources,
        &versions.keys().copied().collect(),
        policy,
        policy.ignore_unreachable_install(),
        &mut advisories,
    )?;
    for (address, user_filter) in composer_indexes(&definitions, packagist_overridden) {
        if user_filter == false {
            continue;
        }
        let result = (|| -> Result<()> {
            let (url, cache, metadata) = client.open_root(root, address, true)?;
            let Some(filter) =
                client.policy_filter(&url, cache.as_deref(), &metadata, user_filter, |name| {
                    policy.list_scope(name).filter(|scope| scope.install)
                })?
            else {
                return Ok(());
            };
            let lazy = parse_lazy_index(&url, &metadata, cache, false, true)?;
            let names: BTreeSet<_> = versions
                .keys()
                .copied()
                .filter(|name| lazy.as_ref().is_none_or(|index| index.admits(name)))
                .collect();
            client.load_policy_filter(
                lazy.as_ref(),
                &filter,
                names,
                versions,
                policy,
                &mut advisories,
            )
        })();
        if let Err(error) = result {
            if !policy.ignore_unreachable_install() {
                return Err(error);
            }
            unreachable.push(error.to_string());
        }
    }
    warn_unreachable_filters(&unreachable);
    Ok(advisories)
}

fn warn_unreachable_filters(unreachable: &[String]) {
    if !unreachable.is_empty() {
        eprintln!(
            "Filter list data could not be fetched from some sources (ignored per policy.ignore-unreachable); matches may be incomplete:"
        );
        for error in unreachable {
            eprintln!("  - {error}");
        }
    }
}

fn composer_indexes<'a>(
    definitions: &'a [Definition<'_, '_>],
    packagist_overridden: bool,
) -> impl Iterator<Item = (&'a str, &'a Value)> {
    definitions
        .iter()
        .filter_map(|(repo, _)| {
            (repo["type"] == "composer")
                .then(|| repo["url"].as_str().map(|url| (url, &repo["filter"])))
                .flatten()
        })
        .chain((!packagist_overridden).then_some((repository_config::PACKAGIST_URL, &Value::Null)))
}

#[allow(
    clippy::too_many_arguments,
    reason = "Repository loading shares explicit client, cache and filter context"
)]
pub(super) fn fetch_audit(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    versions: &BTreeMap<&str, Vec<Constraint>>,
    advisory_names: &BTreeSet<&str>,
    no_cache: bool,
    ignore_unreachable: bool,
    audit_lists: &BTreeMap<&str, bool>,
) -> Result<AuditReport> {
    let mut report = AuditReport::default();
    if versions.is_empty() {
        return Ok(report);
    }
    let ordered: Json = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let (definitions, packagist_overridden) = definitions(global.as_ref(), &ordered, manifest)?;
    let client = Client::new(root, manifest, no_cache)?;
    let sources = filter_sources(manifest)?;
    let active_sources: Vec<_> = sources
        .iter()
        .filter(|source| audit_lists.contains_key(source.list))
        .collect();
    let names = versions.keys().copied().collect();
    for (source, result) in active_sources
        .iter()
        .zip(client.source_responses(&active_sources, &names)?)
    {
        match result {
            Ok(data) => {
                let response = serde_json::json!({"filter": {source.list: data["filter"]}});
                collect_filter_records(&mut report.filters, &response, &[source.list], None);
            }
            Err(error) if ignore_unreachable => report.unreachable.push(error.to_string()),
            Err(error) => return Err(error.into()),
        }
    }
    for (address, user_filter) in composer_indexes(&definitions, packagist_overridden) {
        let mut repository = AuditReport::default();
        if let Err(error) = client.audit_repository(
            root,
            address,
            versions,
            advisory_names,
            user_filter,
            audit_lists,
            &mut repository,
        ) {
            if !ignore_unreachable {
                return Err(error);
            }
            report.unreachable.push(format!("{address}: {error}"));
        }
        report.filters.extend(repository.filters);
        for (name, advisories) in repository.entries {
            report.entries.entry(name).or_default().extend(advisories);
        }
    }
    Ok(report)
}

fn requirements(package: &Value, section: &str) -> impl Iterator<Item = (String, String)> {
    package[section]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, range)| {
            let range = range.as_str()?;
            (!is_platform(name) && valid_package_name(name))
                .then(|| (name.to_ascii_lowercase(), range.to_owned()))
        })
}

#[allow(
    clippy::too_many_arguments,
    reason = "Repository loading shares explicit client, cache and filter context"
)]
fn load_reachable(
    client: &Client,
    repositories: &mut [Repository<'_>],
    manifest: &Value,
    minimum: u8,
    flags: &BTreeMap<String, u8>,
    selection: Selection<'_>,
    policy: &Policy,
    sources: &[(&FilterSource<'_>, Scope)],
    advisories: &mut Advisories,
) -> Result<()> {
    let mut pending: Vec<_> = match selection {
        Selection::Latest(names) => names
            .iter()
            .map(|&name| (name.into(), "*".into()))
            .collect(),
        Selection::Refresh(_) => Vec::new(),
        _ => requirements(manifest, "require")
            .chain(requirements(manifest, "require-dev"))
            .collect(),
    };
    let mut refresh_versions = HashMap::new();
    if let Selection::Partial(lock) | Selection::Refresh(lock) = selection {
        for package in ["packages", "packages-dev"]
            .into_iter()
            .flat_map(|section| lock[section].as_array().into_iter().flatten())
        {
            if selection.is_refresh() {
                if let (Some(name), Some(pretty)) =
                    (package["name"].as_str(), package["version"].as_str())
                {
                    let name = name.to_ascii_lowercase();
                    if let Some(normalized) = version::normalize(pretty) {
                        refresh_versions.insert(name.clone(), normalized);
                    }
                    pending.push((name, pretty.to_owned()));
                }
            } else {
                pending.extend(requirements(package, "require"));
            }
        }
    }
    let mut seen = HashSet::new();
    let mut fetched = HashSet::new();
    let mut covered = HashSet::new();
    let mut advisory_candidates = BTreeSet::new();
    let collect_filter_candidates = !sources.is_empty()
        || repositories.iter().any(|repo| {
            repo.filter
                .as_ref()
                .is_some_and(|filter| filter.endpoint.is_some())
        });
    let mut filter_candidates: BTreeMap<String, Vec<Constraint>> = BTreeMap::new();
    let mut indexes: Vec<HashMap<String, Vec<usize>>> = repositories
        .iter()
        .map(|repo| {
            let mut entries = HashMap::<String, Vec<usize>>::new();
            for (index, package) in repo.packages.iter().enumerate() {
                if let Some(name) = package["name"].as_str() {
                    entries
                        .entry(name.to_ascii_lowercase())
                        .or_default()
                        .push(index);
                }
            }
            entries
        })
        .collect();
    // Each dependency level is batched before loading the next level. A
    // package may be reached through multiple version ranges and is fetched once.
    let meta_progress = super::progress::MetadataProgress::start();
    while !pending.is_empty() {
        let mut required = BTreeMap::<String, Vec<Constraint>>::new();
        for (name, range) in pending.drain(..) {
            if seen.insert((name.clone(), range.clone())) {
                let constraint = Constraint::parse(&range)
                    .ok_or_else(|| format!("invalid constraint {name} {range}"))?;
                required.entry(name).or_default().push(constraint);
            }
        }
        let mut claimed = HashSet::<String>::new();
        for (repository_id, (repo, index)) in repositories.iter_mut().zip(&mut indexes).enumerate()
        {
            if let Some(lazy) = &repo.lazy {
                let mut jobs = Vec::new();
                let policy_metadata = lazy.advisories
                    || repo
                        .filter
                        .as_ref()
                        .is_some_and(|filter| filter.endpoint.is_none());
                for name in required.keys().filter(|name| {
                    (!claimed.contains(*name) || policy_metadata) && repo.admits(name)
                }) {
                    if (!index.contains_key(name) || policy_metadata)
                        && lazy.admits(name)
                        && fetched.insert((repository_id, name.clone()))
                    {
                        if let Some(request) = lazy.request(client, name, false)? {
                            jobs.push(((name, false), request));
                        }
                        if flags.get(name).copied().unwrap_or(minimum) >= 20
                            && let Some(request) = lazy.request(client, name, true)?
                        {
                            jobs.push(((name, true), request));
                        }
                    }
                }
                let (names, requests): (Vec<_>, Vec<_>) = jobs.into_iter().unzip();
                let named_requests: Vec<(&str, &Index)> = names
                    .iter()
                    .zip(&requests)
                    .map(|((name, _), req)| (name.as_str(), req))
                    .collect();
                for ((name, dev), response) in
                    names.into_iter().zip(client.includes_with_progress(
                        &named_requests,
                        lazy.cache.as_deref(),
                        &meta_progress,
                    )?)
                {
                    if lazy.advisories
                        && !dev
                        && let Some(entries) = response["security-advisories"].as_array()
                    {
                        advisories.add(name, entries, policy)?;
                        covered.insert((repository_id, name.clone()));
                    }
                    if !dev && let Some(filter) = &repo.filter {
                        filter.add_records(&response, Some(name), &[], policy, advisories)?;
                    }
                    if claimed.contains(name) {
                        continue;
                    }
                    if let Some(packages) = response["packages"].get(name) {
                        let versions = expand_versions(
                            packages,
                            response["minified"].as_str(),
                            refresh_versions.get(name).map(String::as_str),
                        )?;
                        let entries = index.entry(name.clone()).or_default();
                        for mut package in versions {
                            if package["name"]
                                .as_str()
                                .is_none_or(|candidate| !candidate.eq_ignore_ascii_case(name))
                            {
                                return Err(
                                    "Composer package metadata does not match its index name"
                                        .into(),
                                );
                            }
                            if let Some(notification) = &lazy.notification {
                                package
                                    .as_object_mut()
                                    .expect("validated package")
                                    .entry("notification-url")
                                    .or_insert_with(|| Value::String(notification.clone()));
                            }
                            entries.push(repo.packages.len());
                            repo.packages.push(Cow::Owned(package));
                        }
                    }
                }
            }
            for (name, ranges) in &required {
                if claimed.contains(name) || !repo.admits(name) {
                    continue;
                }
                let Some(entries) = index.get(name) else {
                    continue;
                };
                if repo.canonical {
                    claimed.insert(name.clone());
                }
                for &position in entries {
                    let package = &repo.packages[position];
                    let Some(normalized) = package["version"].as_str().and_then(version::normalize)
                    else {
                        continue;
                    };
                    if version_stability(&normalized) > flags.get(name).copied().unwrap_or(minimum)
                    {
                        continue;
                    }
                    let exact = Constraint::exact(normalized.clone());
                    if ranges.iter().any(|range| range.intersects(&exact)) {
                        if !normalized.starts_with("dev-") {
                            advisory_candidates.insert(name.clone());
                        }
                        if collect_filter_candidates {
                            filter_candidates
                                .entry(name.clone())
                                .or_default()
                                .push(exact);
                        }
                        if matches!(selection, Selection::Resolve | Selection::Partial(_)) {
                            pending.extend(requirements(package, "require").map(
                                |(name, range)| {
                                    (
                                        name,
                                        if range == "self.version" {
                                            normalized.clone()
                                        } else {
                                            range
                                        },
                                    )
                                },
                            ));
                        }
                    }
                }
            }
        }
    }
    meta_progress.finish();
    for (repository_id, repo) in repositories.iter().enumerate() {
        let Some(api) = &repo.advisory_api else {
            continue;
        };
        let names: Vec<_> = advisory_candidates
            .iter()
            .filter(|name| {
                repo.admits(name)
                    && repo.lazy.as_ref().is_none_or(|lazy| lazy.admits(name))
                    && !covered.contains(&(repository_id, (*name).clone()))
            })
            .map(String::as_str)
            .collect();
        client.advisories(api, &names, policy, advisories)?;
    }
    // Reuse package metadata fetched by the solver. Repositories which only
    // provide filter data can answer via a summary or a single JSON request.
    let mut unreachable = Vec::new();
    for (repository_id, repo) in repositories.iter().enumerate() {
        let Some(filter) = &repo.filter else { continue };
        if filter.endpoint.is_none() {
            continue;
        }
        let mut names: BTreeSet<_> = filter_candidates
            .keys()
            .map(String::as_str)
            .filter(|name| {
                repo.admits(name) && repo.lazy.as_ref().is_none_or(|lazy| lazy.admits(name))
            })
            .collect();
        if names.is_empty() {
            continue;
        }
        let loaded: HashSet<_> = fetched
            .iter()
            .filter(|(id, _)| *id == repository_id)
            .map(|(_, name)| name.as_str())
            .collect();
        let result = if !loaded.is_empty() {
            names.retain(|name| !loaded.contains(name));
            client.load_filter_metadata(repo.lazy.as_ref(), filter, names, policy, advisories)
        } else {
            client.load_policy_filter(
                repo.lazy.as_ref(),
                filter,
                names,
                &filter_candidates,
                policy,
                advisories,
            )
        };
        if let Err(error) = result {
            if !policy.ignore_unreachable_filters() {
                return Err(error);
            }
            unreachable.push(error.to_string());
        }
    }
    unreachable.extend(client.blocking_sources(
        sources,
        &filter_candidates.keys().map(String::as_str).collect(),
        policy,
        policy.ignore_unreachable_filters(),
        advisories,
    )?);
    warn_unreachable_filters(&unreachable);
    Ok(())
}

fn expand_versions(data: &Value, format: Option<&str>, locked: Option<&str>) -> Result<Vec<Value>> {
    let matches = |package: &serde_json::Map<String, Value>, locked: &str| {
        let normalized = package.get("version_normalized").and_then(Value::as_str);
        normalized == Some(locked)
            || ((normalized.is_none() || locked.starts_with("dev-"))
                && package
                    .get("version")
                    .and_then(Value::as_str)
                    .and_then(version::normalize)
                    .as_deref()
                    == Some(locked))
    };
    if format.is_none() {
        let owned: Vec<Value>;
        let versions: &[Value] = match data {
            Value::Array(list) => list.as_slice(),
            Value::Object(map) => {
                owned = map.values().cloned().collect();
                owned.as_slice()
            }
            _ => return Err("invalid v2 Composer version list".into()),
        };
        return Ok(if let Some(locked) = locked {
            versions
                .iter()
                .find(|version| {
                    version
                        .as_object()
                        .is_some_and(|version| matches(version, locked))
                })
                .or_else(|| versions.first())
                .cloned()
                .into_iter()
                .collect()
        } else {
            versions.to_vec()
        });
    }
    let versions = data.as_array().ok_or("invalid v2 Composer version list")?;
    if format != Some("composer/2.0") {
        return Err("unsupported Composer metadata minification format".into());
    }
    let mut current = serde_json::Map::new();
    let mut expanded = Vec::with_capacity(if locked.is_some() { 1 } else { versions.len() });
    for (index, change) in versions.iter().enumerate() {
        for (key, value) in change
            .as_object()
            .ok_or("invalid minified Composer metadata")?
        {
            if index > 0 && value == "__unset" {
                current.remove(key);
            } else {
                current.insert(key.clone(), value.clone());
            }
        }
        if let Some(locked) = locked {
            if matches(&current, locked) {
                return Ok(vec![Value::Object(current)]);
            }
            // Preserve evidence of a canonical package even when the locked
            // version is absent from this entire index.
            if index == 0 {
                expanded.push(Value::Object(current.clone()));
            }
        } else {
            expanded.push(Value::Object(current.clone()));
        }
    }
    Ok(expanded)
}

fn decode_advisories(
    names: &[&str],
    responses: Vec<Vec<u8>>,
) -> Result<BTreeMap<String, Vec<Value>>> {
    let requested: HashSet<_> = names.iter().copied().collect();
    let mut result = BTreeMap::<String, Vec<Value>>::new();
    for bytes in responses {
        let mut data: Value = serde_json::from_slice(&bytes)?;
        let entries = data["advisories"].take();
        if entries.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        let Value::Object(entries) = entries else {
            return Err("invalid Composer advisory API response".into());
        };
        for (name, values) in entries {
            let name = name.to_ascii_lowercase();
            if requested.contains(name.as_str()) {
                let values = values
                    .as_array()
                    .ok_or("invalid Composer advisory API entry")?;
                result
                    .entry(name)
                    .or_default()
                    .extend(values.iter().cloned());
            }
        }
    }
    Ok(result)
}

fn collect_filter_records(
    records: &mut Vec<Value>,
    response: &Value,
    lists: &[&str],
    default_package: Option<&str>,
) {
    for list in lists {
        for entry in response["filter"][list].as_array().into_iter().flatten() {
            if let (Some(constraint), Some(package)) = (
                entry["constraint"].as_str(),
                entry["package"].as_str().or(default_package),
            ) {
                records.push(serde_json::json!({
                    "packageName": package,
                    "listName": list,
                    "constraint": constraint,
                    "url": entry["url"],
                    "reason": entry["reason"],
                    "id": entry["id"],
                    "source": entry["source"],
                }));
            }
        }
    }
}

fn enabled_filter_lists<'a>(
    metadata: &'a Value,
    user_filter: &'a Value,
) -> impl Iterator<Item = &'a str> {
    metadata["filter"]["lists"]
        .as_object()
        .filter(|_| {
            user_filter != false
                && metadata["metadata-url"].is_string()
                && metadata["filter"]["metadata"] == true
        })
        .into_iter()
        .flatten()
        .filter(|(name, config)| {
            config["enabled"] == true && user_filter.get(*name).is_none_or(|value| value != false)
        })
        .map(|(name, _)| name.as_str())
}

enum FilterEndpoint {
    Api(Url),
    Summary(Url, Option<PathBuf>),
}

struct PolicyFilter {
    lists: BTreeMap<String, Scope>,
    endpoint: Option<FilterEndpoint>,
}

impl PolicyFilter {
    fn add_records(
        &self,
        response: &Value,
        default_name: Option<&str>,
        api_names: &[&str],
        policy: &Policy,
        advisories: &mut Advisories,
    ) -> Result<()> {
        for (list, scope) in &self.lists {
            let Some(entries) = response["filter"][list].as_array() else {
                continue;
            };
            if let Some(name) = default_name {
                advisories.add_filter(name, list, *scope, entries, policy)?;
            } else {
                for entry in entries {
                    if let Some(name) = entry["package"].as_str()
                        && api_names.binary_search(&name).is_ok()
                    {
                        advisories.add_filter(
                            name,
                            list,
                            *scope,
                            std::slice::from_ref(entry),
                            policy,
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn parse_lazy_index(
    root: &Url,
    metadata: &Value,
    cache: Option<PathBuf>,
    advisories: bool,
    filter_metadata: bool,
) -> Result<Option<LazyIndex>> {
    let (template, providers) = if let Some(template) = metadata["metadata-url"].as_str() {
        if !template.contains("%package%") {
            return Err("Composer metadata-url must contain %package%".into());
        }
        (template, None)
    } else if let Some(template) = metadata["providers-url"].as_str() {
        if !template.contains("%package%") || !template.contains("%hash%") {
            return Err("Composer providers-url must contain %package% and %hash%".into());
        }
        let listing = serde_json::json!({
            "providers": &metadata["providers"],
            "provider-includes": &metadata["provider-includes"],
        });
        (
            template,
            Some(ProviderListings {
                listing,
                hashes: OnceCell::new(),
            }),
        )
    } else {
        return Ok(None);
    };
    let patterns = metadata["available-package-patterns"]
        .as_array()
        .map(|patterns| {
            patterns
                .iter()
                .map(|pattern| {
                    let pattern = pattern.as_str().ok_or("invalid Composer package pattern")?;
                    let escaped = regex::escape(pattern).replace(r"\*", ".*");
                    Ok(Regex::new(&format!("(?i)^{escaped}$"))?)
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;
    let notification = metadata["notify-batch"]
        .as_str()
        .or_else(|| metadata["notify"].as_str())
        .map(|value| root.join(value).map(|url| url.to_string()))
        .transpose()?;
    Ok(Some(LazyIndex {
        root: root.clone(),
        template: template.into(),
        providers,
        cache,
        available: metadata["available-packages"].as_array().map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_ascii_lowercase)
                .collect()
        }),
        patterns,
        notification,
        advisories,
        filter_metadata,
    }))
}

struct ProviderListings {
    listing: Value,
    hashes: OnceCell<HashMap<String, String>>,
}

struct LazyIndex {
    root: Url,
    template: String,
    providers: Option<ProviderListings>,
    cache: Option<PathBuf>,
    available: Option<HashSet<String>>,
    patterns: Option<Vec<Regex>>,
    notification: Option<String>,
    advisories: bool,
    filter_metadata: bool,
}

impl LazyIndex {
    fn admits(&self, name: &str) -> bool {
        if self.available.is_none() && self.patterns.is_none() {
            return true;
        }
        self.available
            .as_ref()
            .is_some_and(|names| names.contains(name))
            || self
                .patterns
                .as_ref()
                .is_some_and(|patterns| patterns.iter().any(|pattern| pattern.is_match(name)))
    }

    fn request(&self, client: &Client, name: &str, dev: bool) -> Result<Option<Index>> {
        if !self.admits(name) {
            return Ok(None);
        }
        if let Some(providers) = &self.providers {
            // A provider response contains all versions, including dev branches.
            if dev {
                return Ok(None);
            }
            let hashes = match providers.hashes.get() {
                Some(hashes) => hashes,
                None => {
                    let hashes = client.provider_hashes(
                        &self.root,
                        self.cache.as_deref(),
                        &providers.listing,
                    )?;
                    providers.hashes.get_or_init(|| hashes)
                }
            };
            return hashes
                .get(name)
                .map(|hash| {
                    let address = self
                        .template
                        .replace("%package%", name)
                        .replace("%hash%", hash);
                    Ok(Index {
                        url: index_url(&self.root, &address)?,
                        key: format!("provider-{}.json", name.replace('/', "$")),
                        checksum: Some(Checksum::Sha256(hash.clone())),
                        optional: false,
                        advisory: false,
                    })
                })
                .transpose();
        }
        let file = if dev {
            format!("{name}~dev")
        } else {
            name.to_owned()
        };
        Ok(Some(Index {
            url: index_url(&self.root, &self.template.replace("%package%", &file))?,
            key: format!("provider-{}.json", file.replace('/', "~")),
            checksum: None,
            optional: true,
            advisory: (self.advisories || self.filter_metadata) && !dev,
        }))
    }

    fn requests<'a>(
        &self,
        client: &Client,
        names: impl IntoIterator<Item = &'a str>,
        dev: bool,
    ) -> Result<(Vec<&'a str>, Vec<Index>)> {
        let mut requests = Vec::new();
        for name in names {
            if let Some(request) = self.request(client, name, dev)? {
                requests.push((name, request));
            }
        }
        Ok(requests.into_iter().unzip())
    }
}

fn index_url(root: &Url, address: &str) -> Result<Url> {
    let url = root.join(address)?;
    if url.scheme() == "file" && root.scheme() != "file" {
        return Err("remote Composer index cannot include a local file".into());
    }
    Ok(url)
}

fn provider_hash(metadata: &Value) -> Result<&str> {
    metadata["sha256"]
        .as_str()
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| "invalid Composer provider SHA-256 checksum".into())
}

fn add_provider_listing(
    root: &Url,
    data: &Value,
    hashes: &mut HashMap<String, String>,
    pending: &mut Vec<Index>,
) -> Result<()> {
    if let Some(entries) = data["providers"].as_object() {
        for (name, metadata) in entries {
            hashes.insert(
                name.to_ascii_lowercase(),
                provider_hash(metadata)?.to_owned(),
            );
        }
    }
    if let Some(includes) = data["provider-includes"].as_object() {
        for (template, metadata) in includes.iter().rev() {
            let hash = provider_hash(metadata)?;
            pending.push(Index {
                url: index_url(root, &template.replace("%hash%", hash))?,
                key: cache_key(&template.replace("%hash%", "").replace('$', ""), ".$~_"),
                checksum: Some(Checksum::Sha256(hash.to_owned())),
                optional: false,
                advisory: false,
            });
        }
    }
    Ok(())
}

struct RepositoryIndex {
    packages: Vec<Value>,
    lazy: Option<LazyIndex>,
    advisory_api: Option<Url>,
    filter: Option<PolicyFilter>,
}

pub(super) struct Connectivity(Client);

impl Connectivity {
    pub(super) fn new(root: &Path, manifest: &Value) -> Result<Self> {
        let mut client = Client::new(root, manifest, true)?;
        // Diagnose probes HTTP even when dependency downloads require HTTPS.
        client.secure_http = false;
        Ok(Self(client))
    }

    pub(super) fn get(&self, url: &Url) -> Result<Vec<u8>> {
        self.get_with_headers(url, &[])
    }

    pub(super) fn get_with_headers(&self, url: &Url, extra: &[String]) -> Result<Vec<u8>> {
        let mut request = http()?;
        request.connect_timeout(Duration::from_secs(5))?;
        request.timeout(Duration::from_secs(15))?;
        match self
            .0
            .fetch_with_headers(&mut request, url, None, None, extra)?
        {
            Response::Data(body, _) => Ok(body),
            Response::Missing => Err("HTTP 404".into()),
            Response::NotModified => Err("unexpected HTTP 304".into()),
        }
    }
}

struct Client {
    auth: Auth,
    cache: Option<PathBuf>,
    read_only: bool,
    secure_http: bool,
    cafile: Option<PathBuf>,
    offline: bool,
    concurrency: usize,
    hook: Option<super::download::DownloadHookClient>,
}

impl Client {
    fn new(root: &Path, manifest: &Value, no_cache: bool) -> Result<Self> {
        Ok(Self {
            auth: Auth::load(root, manifest)?,
            cache: (!no_cache)
                .then(|| cache::CachePaths::from_config(root, manifest).repo)
                .flatten(),
            read_only: cache::read_only(manifest),
            secure_http: manifest["config"]["secure-http"].as_bool() != Some(false),
            cafile: manifest["config"]["cafile"]
                .as_str()
                .map(|file| root.join(file)),
            offline: env::var_os("COMPOSER_DISABLE_NETWORK")
                .is_some_and(|value| !value.is_empty() && value != "0"),
            concurrency: env::var("COMPOSER_MAX_PARALLEL_HTTP")
                .ok()
                .and_then(|value| value.parse::<i32>().ok())
                .map_or(32, |value| value.clamp(1, 50) as usize),
            hook: None,
        })
    }

    fn open_root(
        &self,
        project: &Path,
        address: &str,
        reuse_fresh: bool,
    ) -> Result<(Url, Option<PathBuf>, Value)> {
        let address = address.trim_end_matches('/');
        let url = if address.contains("://") {
            Url::parse(address)?
        } else {
            Url::from_file_path(project.join(address))
                .map_err(|_| "invalid local Composer repository path")?
        };
        self.check_url(&url)?;
        let root = if url.path().contains(".json") {
            url.clone()
        } else {
            let mut root = url.clone();
            root.path_segments_mut()
                .map_err(|_| "invalid Composer repository URL")?
                .push("packages.json");
            root
        };
        let cache = self.cache.as_ref().map(|path| {
            let key = if url.query().is_some() {
                hex::encode(Sha1::digest(url.as_str().as_bytes()))
            } else {
                cache_key(url.as_str().trim_end_matches('/'), "")
            };
            path.join(key)
        });
        if reuse_fresh
            && root.scheme() != "file"
            && let Some(path) = cache.as_ref().map(|path| path.join("packages.json"))
            && fs::metadata(&path)
                .ok()
                .and_then(|info| info.modified().ok())
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|elapsed| elapsed < Duration::from_secs(600))
            && let Ok(bytes) = fs::read(path)
            && let Ok(metadata @ Value::Object(_)) = serde_json::from_slice(&bytes)
        {
            return Ok((root, cache, metadata));
        }
        let request = Index {
            url: root.clone(),
            key: "packages.json".into(),
            checksum: None,
            optional: false,
            advisory: false,
        };
        let metadata = self.index(&mut http()?, &request, cache.as_deref())?;
        Ok((root, cache, metadata))
    }

    fn search_index(
        &self,
        project: &Path,
        address: &str,
        query: &search::Query,
    ) -> Result<Vec<Json>> {
        use search::Mode;
        let (root, cache, metadata) = self.open_root(project, address, true)?;
        if query.mode == Mode::FullText
            && let Some(template) = metadata["search"].as_str()
        {
            let query_text: String =
                url::form_urlencoded::byte_serialize(query.text.as_bytes()).collect();
            let query_text = query_text.replace('*', "%2A");
            let url = template
                .replace("%query%", &query_text)
                .replace("%type%", query.kind.as_deref().unwrap_or_default());
            let data = self.search_response(&root, &url)?;
            return match data.get("results") {
                Some(Json::List(results)) => Ok(results
                    .iter()
                    .filter(|entry| !search::truthy(entry.get("virtual")))
                    .cloned()
                    .collect()),
                _ => Ok(Vec::new()),
            };
        }
        let lazy = ["metadata-url", "providers-url", "providers-lazy-url"]
            .into_iter()
            .any(|name| metadata[name].is_string())
            || metadata["provider-includes"].is_object();
        let available = metadata["available-packages"].as_array();
        if query.mode == Mode::Vendor || lazy || available.is_some() {
            let names = if let Some(available) = available {
                available
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            } else if let Some(template) = metadata["list"].as_str() {
                self.search_package_list(&root, template, cache.as_deref())?
            } else if lazy {
                metadata["packages"]
                    .as_object()
                    .into_iter()
                    .flat_map(|map| map.keys().cloned())
                    .collect()
            } else {
                self.collect_packages(&root, cache.as_deref(), metadata)?
                    .into_iter()
                    .filter_map(|package| package["name"].as_str().map(str::to_owned))
                    .collect()
            };
            let mut seen = HashSet::new();
            return Ok(names
                .iter()
                .filter_map(|name| {
                    let name = if query.mode == Mode::Vendor {
                        search::vendor(name)
                    } else {
                        name
                    };
                    (query.pattern.is_match(name) && seen.insert(name))
                        .then(|| search::row(name, Some("")))
                })
                .collect());
        }
        let packages = self.collect_packages(&root, cache.as_deref(), metadata)?;
        let mut query = query.clone();
        // Static Composer indexes use the array repository fallback without a package type.
        query.kind = None;
        Ok(search::packages(&packages, &query))
    }

    fn search_response(&self, root: &Url, address: &str) -> Result<Json> {
        let url = root.join(address)?;
        if root.scheme() != "file" && url.scheme() == "file" {
            return Err("remote Composer search cannot read a local file".into());
        }
        self.check_url(&url)?;
        if self.offline && url.scheme() != "file" {
            return Err("network disabled for Composer search".into());
        }
        let Response::Data(body, _) = self.fetch(&mut http()?, &url, None, None)? else {
            return Err("Composer search returned no response data".into());
        };
        Ok(serde_json::from_slice(&body)?)
    }

    fn search_package_list(
        &self,
        root: &Url,
        address: &str,
        cache: Option<&Path>,
    ) -> Result<Vec<String>> {
        let path = cache.map(|dir| dir.join("package-list.txt"));
        if let Some(path) = &path
            && fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age < Duration::from_secs(600))
            && let Ok(text) = fs::read_to_string(path)
        {
            return Ok(text.lines().map(str::to_owned).collect());
        }
        let result = self.search_response(root, address)?;
        let Some(Json::List(names)) = result.get("packageNames") else {
            return Err("invalid Composer package list".into());
        };
        let names: Vec<_> = names
            .iter()
            .filter_map(|name| match name {
                Json::Text(name) => Some(name.to_owned()),
                _ => None,
            })
            .collect();
        if !self.read_only
            && let Some(path) = path
        {
            let _ = store(
                &path,
                names
                    .join(
                        "
",
                    )
                    .as_bytes(),
            );
        }
        Ok(names)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Repository loading shares explicit client, cache and filter context"
    )]
    fn audit_repository(
        &self,
        project: &Path,
        address: &str,
        versions: &BTreeMap<&str, Vec<Constraint>>,
        advisory_names: &BTreeSet<&str>,
        user_filter: &Value,
        audit_lists: &BTreeMap<&str, bool>,
        report: &mut AuditReport,
    ) -> Result<()> {
        let (root, cache, metadata) = self.open_root(project, address, true)?;
        let config = &metadata["security-advisories"];
        let api = config["api-url"].as_str();
        let use_metadata = config["metadata"] == true && api.is_none();
        let filter_lists: Vec<_> = enabled_filter_lists(&metadata, user_filter)
            .filter(|list| audit_lists.contains_key(list))
            .collect();
        let lazy = parse_lazy_index(
            &root,
            &metadata,
            cache.clone(),
            use_metadata || !filter_lists.is_empty(),
            false,
        )?;
        let admits = |name: &&str| lazy.as_ref().is_none_or(|index| index.admits(name));
        let advisory_names: Vec<_> = advisory_names.iter().copied().filter(admits).collect();
        if let Some(address) = api {
            let api = self.policy_endpoint(&root, address)?;
            if !matches!(api.scheme(), "http" | "https") {
                return Err("Composer advisory API requires an HTTP URL".into());
            }
            report.entries = decode_advisories(
                &advisory_names,
                self.advisory_responses(&api, &advisory_names)?,
            )?;
        }
        let mut filter_names = BTreeSet::new();
        if !filter_lists.is_empty() {
            filter_names.extend(versions.keys().copied().filter(admits));
            if !filter_names.is_empty() && !(use_metadata && !advisory_names.is_empty()) {
                let filter = &metadata["filter"];
                if let Some(address) = filter["api-url"]
                    .as_str()
                    .filter(|address| !address.is_empty())
                {
                    let endpoint = self.policy_endpoint(&root, address)?;
                    let result = self.filter_api(&endpoint, &filter_names, &filter_lists)?;
                    collect_filter_records(&mut report.filters, &result, &filter_lists, None);
                    filter_names.clear();
                } else if let Some(address) = filter["summary-url"]
                    .as_str()
                    .filter(|address| !address.is_empty())
                {
                    let endpoint = self.policy_endpoint(&root, address)?;
                    let candidates =
                        self.filter_summary(endpoint, cache.as_deref(), &filter_lists, versions)?;
                    filter_names.retain(|name| candidates.contains(*name));
                }
            }
        }
        if let Some(lazy) = &lazy {
            let mut names = filter_names.clone();
            if use_metadata {
                names.extend(advisory_names.iter().copied());
            }
            let (names, requests) = lazy.requests(self, names, false)?;
            for (name, response) in names
                .into_iter()
                .zip(self.includes(&requests, cache.as_deref())?)
            {
                if use_metadata
                    && advisory_names.binary_search(&name).is_ok()
                    && let Some(records) = response["security-advisories"].as_array()
                {
                    report.entries.insert(name.to_owned(), records.clone());
                }
                if filter_names.contains(name) {
                    collect_filter_records(
                        &mut report.filters,
                        &response,
                        &filter_lists,
                        Some(name),
                    );
                }
            }
        }
        Ok(())
    }

    fn policy_endpoint(&self, root: &Url, address: &str) -> Result<Url> {
        let url = root.join(address)?;
        self.check_url(&url)?;
        if url.scheme() == "file" && root.scheme() != "file" {
            return Err("remote Composer index cannot include a local file".into());
        }
        Ok(url)
    }

    fn source_responses(
        &self,
        sources: &[&FilterSource<'_>],
        names: &BTreeSet<&str>,
    ) -> Result<Vec<std::result::Result<Value, RequestFailure>>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        self.parallel(sources, |request, source| {
            Ok(self
                .filter_api_response(request, &source.url, names, &[source.list])
                .map_err(|error| RequestFailure {
                    message: format!("{}: {error}", publication_source(source.url.as_str())),
                    transport: is_transport_error(error.as_ref()),
                }))
        })
    }

    fn blocking_sources(
        &self,
        sources: &[(&FilterSource<'_>, Scope)],
        names: &BTreeSet<&str>,
        policy: &Policy,
        ignore_unreachable: bool,
        advisories: &mut Advisories,
    ) -> Result<Vec<String>> {
        let endpoints: Vec<_> = sources.iter().map(|(source, _)| *source).collect();
        let mut unreachable = Vec::new();
        for ((source, scope), response) in sources
            .iter()
            .zip(self.source_responses(&endpoints, names)?)
        {
            match response {
                Ok(data) => {
                    for entry in data["filter"].as_array().into_iter().flatten() {
                        if let Some(name) = entry["package"].as_str()
                            && names.contains(name)
                        {
                            advisories.add_filter(
                                name,
                                source.list,
                                *scope,
                                std::slice::from_ref(entry),
                                policy,
                            )?;
                        }
                    }
                }
                Err(error) if ignore_unreachable => unreachable.push(error.to_string()),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(unreachable)
    }

    fn filter_api(&self, url: &Url, names: &BTreeSet<&str>, lists: &[&str]) -> Result<Value> {
        let data = self.filter_api_response(&mut http()?, url, names, lists)?;
        if data["filter"].is_object() || data["filter"].as_array().is_some_and(Vec::is_empty) {
            return Ok(data);
        }
        Err(format!("Filter api-url {url} returned an unexpected response").into())
    }

    fn filter_api_response(
        &self,
        request: &mut Easy,
        url: &Url,
        names: &BTreeSet<&str>,
        lists: &[&str],
    ) -> Result<Value> {
        if self.offline {
            return Err(RequestFailure::transport(
                "Composer filter API requires an enabled HTTP connection",
            )
            .into());
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Composer filter API requires an HTTP URL".into());
        }
        let packages: Vec<_> = names
            .iter()
            .map(|name| format!("pkg://composer/{name}"))
            .collect();
        let payload =
            serde_json::to_vec(&serde_json::json!({"packages": packages, "lists": lists}))?;
        request.timeout(Duration::from_secs(10))?;
        if let Response::Data(bytes, _) = self.fetch(
            request,
            url,
            None,
            Some((&payload, "Content-Type: application/json")),
        )? {
            return Ok(serde_json::from_slice(&bytes)?);
        }
        Err("Composer filter API returned an unexpected response".into())
    }

    fn filter_summary<K: Borrow<str> + Ord>(
        &self,
        url: Url,
        cache: Option<&Path>,
        lists: &[&str],
        versions: &BTreeMap<K, Vec<Constraint>>,
    ) -> Result<HashSet<String>> {
        let index = Index {
            url,
            key: "filter-summary.json".into(),
            checksum: None,
            optional: false,
            advisory: true,
        };
        let data = self.index(&mut http()?, &index, cache)?;
        let mut names = HashSet::new();
        if data["filter"].as_array().is_some_and(Vec::is_empty) {
            return Ok(names);
        }
        let entries = data["filter"]
            .as_object()
            .ok_or("invalid Composer filter summary")?;
        for (list, packages) in entries {
            let relevant = lists.contains(&list.as_str());
            if packages.as_array().is_some_and(Vec::is_empty) {
                continue;
            }
            for (name, constraint) in packages
                .as_object()
                .ok_or("invalid Composer filter summary list")?
            {
                let text = constraint
                    .as_str()
                    .ok_or("invalid Composer filter summary constraint")?;
                if !relevant {
                    continue;
                }
                let name = if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
                    Cow::Owned(name.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(name.as_str())
                };
                if let Some(locked) = versions.get(name.as_ref()) {
                    let range = Constraint::parse(text)
                        .ok_or("invalid Composer filter summary version range")?;
                    if locked.iter().any(|version| version.intersects(&range)) {
                        names.insert(name.into_owned());
                    }
                }
            }
        }
        Ok(names)
    }

    fn load_filter_metadata(
        &self,
        lazy: Option<&LazyIndex>,
        filter: &PolicyFilter,
        names: BTreeSet<&str>,
        policy: &Policy,
        advisories: &mut Advisories,
    ) -> Result<()> {
        let Some(lazy) = lazy else {
            return Ok(());
        };
        let (names, requests) = lazy.requests(self, names, false)?;
        for (name, response) in names
            .into_iter()
            .zip(self.includes(&requests, lazy.cache.as_deref())?)
        {
            filter.add_records(&response, Some(name), &[], policy, advisories)?;
        }
        Ok(())
    }

    fn policy_filter(
        &self,
        root: &Url,
        cache: Option<&Path>,
        metadata: &Value,
        user_filter: &Value,
        scope: impl Fn(&str) -> Option<Scope>,
    ) -> Result<Option<PolicyFilter>> {
        let filter_lists: BTreeMap<_, _> = enabled_filter_lists(metadata, user_filter)
            .filter_map(|name| scope(name).map(|scope| (name.to_owned(), scope)))
            .collect();
        Ok(if filter_lists.is_empty() {
            None
        } else {
            let config = &metadata["filter"];
            let endpoint = if let Some(address) = config["api-url"]
                .as_str()
                .filter(|address| !address.is_empty())
            {
                Some(FilterEndpoint::Api(self.policy_endpoint(root, address)?))
            } else if let Some(address) = config["summary-url"]
                .as_str()
                .filter(|address| !address.is_empty())
            {
                Some(FilterEndpoint::Summary(
                    self.policy_endpoint(root, address)?,
                    cache.map(Path::to_path_buf),
                ))
            } else {
                None
            };
            Some(PolicyFilter {
                lists: filter_lists,
                endpoint,
            })
        })
    }

    fn load_policy_filter<K: Borrow<str> + Ord>(
        &self,
        lazy: Option<&LazyIndex>,
        filter: &PolicyFilter,
        mut names: BTreeSet<&str>,
        versions: &BTreeMap<K, Vec<Constraint>>,
        policy: &Policy,
        advisories: &mut Advisories,
    ) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let lists: Vec<_> = filter.lists.keys().map(String::as_str).collect();
        match &filter.endpoint {
            Some(FilterEndpoint::Api(url)) => {
                let response = self.filter_api(url, &names, &lists)?;
                return filter.add_records(
                    &response,
                    None,
                    &names.iter().copied().collect::<Vec<_>>(),
                    policy,
                    advisories,
                );
            }
            Some(FilterEndpoint::Summary(url, cache)) => {
                let matches =
                    self.filter_summary(url.clone(), cache.as_deref(), &lists, versions)?;
                names.retain(|name| matches.contains(*name));
            }
            None => {}
        }
        self.load_filter_metadata(lazy, filter, names, policy, advisories)
    }

    fn packages(
        &self,
        project: &Path,
        address: &str,
        policy: &Policy,
        user_filter: &Value,
    ) -> Result<RepositoryIndex> {
        let (root, cache, metadata) = self.open_root(project, address, false)?;
        let filter =
            self.policy_filter(&root, cache.as_deref(), &metadata, user_filter, |name| {
                policy.list_scope(name)
            })?;
        let v2 = metadata["metadata-url"].is_string();
        let advisories = policy.block && v2 && metadata["security-advisories"]["metadata"] == true;
        let advisory_api = if policy.block && v2 {
            metadata["security-advisories"]["api-url"]
                .as_str()
                .map(|address| root.join(address))
                .transpose()?
        } else {
            None
        };
        if let Some(api) = &advisory_api {
            self.check_url(api)?;
            if !matches!(api.scheme(), "http" | "https") {
                return Err("Composer advisory API requires an HTTP URL".into());
            }
        }
        let lazy = parse_lazy_index(
            &root,
            &metadata,
            cache.clone(),
            advisories,
            filter.is_some(),
        )?;
        if lazy.is_none() && metadata["providers-lazy-url"].is_string() {
            return Err("Composer providers-lazy-url metadata is not yet supported".into());
        }
        let packages = self.collect_packages(&root, cache.as_deref(), metadata)?;
        Ok(RepositoryIndex {
            packages,
            lazy,
            advisory_api,
            filter,
        })
    }

    fn provider_hashes(
        &self,
        root: &Url,
        cache: Option<&Path>,
        listing: &Value,
    ) -> Result<HashMap<String, String>> {
        let mut hashes = HashMap::new();
        let mut pending = Vec::new();
        let mut seen: HashMap<Url, Option<String>> = HashMap::new();
        add_provider_listing(root, listing, &mut hashes, &mut pending)?;
        if !pending.is_empty() {
            let mut request = http()?;
            while let Some(index) = pending.pop() {
                let checksum = index.checksum();
                if let Some(previous) = seen.get(&index.url) {
                    if previous.as_deref() != checksum {
                        return Err("conflicting Composer provider include checksums".into());
                    }
                    continue;
                }
                seen.insert(index.url.clone(), checksum.map(str::to_owned));
                let data = self.index(&mut request, &index, cache)?;
                add_provider_listing(root, &data, &mut hashes, &mut pending)?;
            }
        }
        Ok(hashes)
    }

    fn collect_packages(
        &self,
        root: &Url,
        cache: Option<&Path>,
        metadata: Value,
    ) -> Result<Vec<Value>> {
        let mut data = vec![metadata];
        let mut packages = Vec::new();
        let mut seen = HashMap::from([(root.clone(), None)]);
        let mut pending = Vec::new();

        loop {
            for mut index in data {
                if let Some(entries) = index.get_mut("packages").and_then(Value::as_object_mut) {
                    for versions in entries.values_mut() {
                        match versions {
                            Value::Object(versions) => {
                                packages.extend(std::mem::take(versions).into_values())
                            }
                            Value::Array(versions) => packages.append(versions),
                            _ => return Err("invalid Composer repository version list".into()),
                        }
                    }
                }
                if let Some(includes) = index["includes"].as_object() {
                    for (name, metadata) in includes {
                        let url = index_url(root, name)?;
                        let sha1 = metadata["sha1"].as_str().map(str::to_ascii_lowercase);
                        match seen.get(&url) {
                            Some(previous) if previous != &sha1 => {
                                return Err("conflicting Composer include checksums".into());
                            }
                            Some(_) => {}
                            None => {
                                seen.insert(url.clone(), sha1.clone());
                                pending.push(Index {
                                    url,
                                    key: cache_key(name, ".$~_"),
                                    checksum: sha1.map(Checksum::Sha1),
                                    optional: false,
                                    advisory: false,
                                });
                            }
                        }
                    }
                }
            }
            if pending.is_empty() {
                return Ok(packages);
            }
            data = self.includes(&pending, cache)?;
            pending.clear();
        }
    }

    fn includes(&self, indexes: &[Index], cache: Option<&Path>) -> Result<Vec<Value>> {
        self.parallel(indexes, |request, index| self.index(request, index, cache))
    }

    fn includes_with_progress(
        &self,
        indexes: &[(&str, &Index)],
        cache: Option<&Path>,
        progress: &super::progress::MetadataProgress,
    ) -> Result<Vec<Value>> {
        progress.prepare_lanes(indexes.len());
        self.parallel(indexes, |request, (name, index)| {
            let _lane = progress.begin_package(name);
            let value = self.index(request, index, cache)?;
            drop(_lane);
            progress.record_package(name);
            Ok(value)
        })
    }

    fn parallel<T: Sync, R: Send>(
        &self,
        jobs: &[T],
        run: impl Fn(&mut Easy, &T) -> Result<R> + Sync,
    ) -> Result<Vec<R>> {
        let worker_count = self.concurrency.min(jobs.len());
        if worker_count == 0 {
            return Ok(Vec::new());
        }
        if worker_count == 1 {
            let mut request = http()?;
            return jobs.iter().map(|job| run(&mut request, job)).collect();
        }
        let next = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let mut resolved: Vec<_> = std::iter::repeat_with(|| None).take(jobs.len()).collect();
        let run = &run;
        thread::scope(|scope| -> Result<()> {
            let mut workers = Vec::with_capacity(worker_count);
            for _ in 0..worker_count {
                workers.push(thread::Builder::new().spawn_scoped(scope, || {
                    let mut request = http().map_err(RequestFailure::from_error)?;
                    let mut results = Vec::new();
                    while !failed.load(Relaxed) {
                        let index = next.fetch_add(1, Relaxed);
                        let Some(job) = jobs.get(index) else {
                            break;
                        };
                        let result = run(&mut request, job).map_err(RequestFailure::from_error);
                        let stop = result.is_err();
                        results.push((index, result));
                        if stop {
                            failed.store(true, Relaxed);
                            break;
                        }
                    }
                    Ok::<_, RequestFailure>(results)
                })?);
            }
            for worker in workers {
                for (index, result) in worker
                    .join()
                    .map_err(|_| "repository download worker panicked")??
                {
                    resolved[index] = Some(result);
                }
            }
            Ok(())
        })?;
        // Preserve repository order even though requests can finish out of order.
        resolved
            .into_iter()
            .flatten()
            .map(|result| result.map_err(Into::into))
            .collect()
    }

    fn advisories(
        &self,
        api: &Url,
        names: &[&str],
        policy: &Policy,
        advisories: &mut Advisories,
    ) -> Result<()> {
        let responses = match self.advisory_responses(api, names) {
            Ok(entries) => entries,
            Err(error) if policy.ignore_unreachable => {
                eprintln!(
                    "Composer advisory API could not be reached ({error}); ignored per policy.ignore-unreachable."
                );
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        for (name, entries) in decode_advisories(names, responses)? {
            advisories.add(&name, &entries, policy)?;
        }
        Ok(())
    }

    fn advisory_responses(&self, api: &Url, names: &[&str]) -> Result<Vec<Vec<u8>>> {
        const BATCH_SIZE: usize = 500;
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let batches: Vec<_> = names.chunks(BATCH_SIZE).collect();
        self.parallel(&batches, |request, names| {
            if self.offline {
                return Err(RequestFailure::transport("network disabled").into());
            }
            request.timeout(Duration::from_secs(10))?;
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            for (index, name) in names.iter().enumerate() {
                query.append_pair(&format!("packages[{index}]"), name);
            }
            let query = query.finish();
            match self.fetch(
                request,
                api,
                None,
                Some((
                    query.as_bytes(),
                    "Content-Type: application/x-www-form-urlencoded",
                )),
            )? {
                Response::Data(bytes, _) => Ok(bytes),
                Response::Missing => {
                    Err(RequestFailure::transport("Composer advisory API returned HTTP 404").into())
                }
                Response::NotModified => {
                    Err("unexpected HTTP 304 from Composer advisory API".into())
                }
            }
        })
    }

    fn check_url(&self, url: &Url) -> Result<()> {
        if !(matches!(url.scheme(), "file" | "https")
            || (!self.secure_http && url.scheme() == "http"))
        {
            return Err("Composer repository blocked by the project's transport policy".into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("authenticated Composer repository URLs are not yet supported".into());
        }
        Ok(())
    }

    fn index(&self, request: &mut Easy, index: &Index, cache: Option<&Path>) -> Result<Value> {
        let mut url = index.url.clone();
        let mut key = index.key.clone();
        let mut extra_headers = Vec::new();
        if let Some(hook) = &self.hook {
            let context = serde_json::json!({"repository": url.as_str()});
            let outcome =
                hook.pre_file_download(url.as_str(), "metadata", &context, &Value::Null)?;
            if let Some(custom_key) = outcome.cache_key {
                key = cache_key(&custom_key, ".$~_");
            } else if outcome.url != url.as_str() {
                key = cache_key(&outcome.url, ".$~_");
            }
            if outcome.url != url.as_str() {
                url = Url::parse(&outcome.url)?;
            }
            extra_headers = super::download::extract_http_headers(&outcome.transport_options);
        }
        self.check_url(&url)?;
        if index.optional
            && url.scheme() == "file"
            && url.to_file_path().is_ok_and(|path| !path.exists())
        {
            return Ok(Value::Null);
        }
        let path = cache.map(|cache| cache.join(&key));
        let cached = path
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .filter(|bytes| index.valid(bytes))
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        if (index.checksum.is_some() || (self.offline && url.scheme() != "file"))
            && let Some(cached) = cached
        {
            if let Some(hook) = &self.hook {
                let context = serde_json::json!({"repository": url.as_str()});
                hook.post_file_download(
                    path.as_deref(),
                    index.checksum(),
                    url.as_str(),
                    "metadata",
                    &context,
                )?;
            }
            return Ok(cached);
        }
        if self.offline && url.scheme() != "file" {
            if index.optional && !index.advisory {
                return Ok(Value::Null);
            }
            return Err(RequestFailure::transport(format!(
                "Network disabled, request canceled: {}",
                publication_source(url.as_str())
            ))
            .into());
        }
        let modified = cached
            .as_ref()
            .and_then(|data| data["last-modified"].as_str());
        let response = self.fetch_with_headers(request, &url, modified, None, &extra_headers);
        let (mut bytes, modified) = match response {
            Ok(Response::Data(body, modified)) => (body, modified),
            Ok(Response::NotModified) => {
                if let Some(hook) = &self.hook {
                    let context = serde_json::json!({"repository": url.as_str()});
                    hook.post_file_download(
                        path.as_deref(),
                        index.checksum(),
                        url.as_str(),
                        "metadata",
                        &context,
                    )?;
                }
                return cached
                    .ok_or_else(|| "repository returned 304 without cached metadata".into());
            }
            Ok(Response::Missing) if index.optional => {
                if index.advisory
                    && !self.read_only
                    && let Some(path) = path
                {
                    let _ = store(&path, b"{}");
                }
                return Ok(Value::Null);
            }
            Ok(Response::Missing) => {
                return Err(
                    RequestFailure::transport("repository metadata returned HTTP 404").into(),
                );
            }
            Err(error) => return cached.ok_or(error),
        };
        if !index.valid(&bytes) {
            return Err("Composer include checksum mismatch".into());
        }
        let mut data: Value = serde_json::from_slice(&bytes)?;
        if !data.is_object() {
            return Err("invalid Composer repository index".into());
        }
        if index.checksum.is_none()
            && let Some(modified) = modified
        {
            data["last-modified"] = Value::String(modified);
            bytes = serde_json::to_vec(&data)?;
        }
        if !self.read_only
            && let Some(path) = &path
        {
            let _ = store(path, &bytes);
        }
        if let Some(hook) = &self.hook {
            let context = serde_json::json!({"repository": url.as_str()});
            hook.post_file_download(
                path.as_deref(),
                index.checksum(),
                url.as_str(),
                "metadata",
                &context,
            )?;
        }
        Ok(data)
    }

    fn fetch(
        &self,
        request: &mut Easy,
        url: &Url,
        modified: Option<&str>,
        post: Option<(&[u8], &str)>,
    ) -> Result<Response> {
        self.fetch_with_headers(request, url, modified, post, &[])
    }

    fn fetch_with_headers(
        &self,
        request: &mut Easy,
        url: &Url,
        modified: Option<&str>,
        mut post: Option<(&[u8], &str)>,
        extra_headers: &[String],
    ) -> Result<Response> {
        let mut url = url.clone();
        let mut redirects = 0;
        let mut retries = 0;
        loop {
            self.check_url(&url)?;
            if url.scheme() == "https"
                && let Some(cafile) = &self.cafile
            {
                request.cainfo(cafile)?;
            }
            let mut headers = List::new();
            if let Some((body, content_type)) = post {
                request.post(true)?;
                request.post_fields_copy(body)?;
                headers.append(content_type)?;
            } else {
                request.get(true)?;
            }
            if let Some(value) = modified.filter(|value| !value.contains(['\r', '\n'])) {
                headers.append(&format!("If-Modified-Since: {value}"))?;
            }
            self.auth.append(&url, &mut headers)?;
            for h in extra_headers {
                headers.append(h)?;
            }
            request.http_headers(headers)?;
            request.url(url.as_str())?;
            let mut body = Vec::new();
            let mut timestamp = None;
            {
                let mut transfer = request.transfer();
                transfer.write_function(|bytes| {
                    body.extend_from_slice(bytes);
                    Ok(bytes.len())
                })?;
                transfer.header_function(|line| {
                    if let Some((name, value)) = std::str::from_utf8(line)
                        .ok()
                        .and_then(|line| line.split_once(':'))
                        && name.eq_ignore_ascii_case("last-modified")
                    {
                        timestamp = Some(value.trim().to_owned());
                    }
                    true
                })?;
                if let Err(err) = transfer.perform() {
                    if retries < 2
                        && (err.is_ssl_connect_error()
                            || err.is_recv_error()
                            || err.is_send_error()
                            || err.is_operation_timedout()
                            || err.is_couldnt_connect()
                            || err.is_got_nothing())
                    {
                        drop(transfer);
                        retries += 1;
                        thread::sleep(Duration::from_millis(150 * retries));
                        continue;
                    }
                    return Err(err.into());
                }
            }
            match request.response_code()? {
                0 | 200..=299 => return Ok(Response::Data(body, timestamp)),
                304 => return Ok(Response::NotModified),
                404 => return Ok(Response::Missing),
                301 | 302 | 303 | 307 | 308 if redirects < 10 => {
                    let target = request
                        .redirect_url()?
                        .ok_or("repository redirect has no location")?;
                    let next = url.join(target)?;
                    self.check_url(&next)?;
                    if next.scheme() == "file" {
                        return Err("repository redirect to a local file was blocked".into());
                    }
                    if matches!(request.response_code()?, 301..=303) {
                        post = None;
                    }
                    url = next;
                    redirects += 1;
                }
                500 | 502 | 503 | 504 if retries < 2 => {
                    retries += 1;
                    thread::sleep(Duration::from_millis(100 * retries));
                }
                status => {
                    return Err(RequestFailure::transport(format!(
                        "repository metadata returned HTTP {status}"
                    ))
                    .into());
                }
            }
        }
    }
}

struct Index {
    url: Url,
    key: String,
    checksum: Option<Checksum>,
    optional: bool,
    advisory: bool,
}

impl Index {
    fn checksum(&self) -> Option<&str> {
        self.checksum.as_ref().map(Checksum::as_str)
    }

    fn valid(&self, bytes: &[u8]) -> bool {
        match &self.checksum {
            None => true,
            Some(Checksum::Sha1(hash)) => {
                hex::encode(Sha1::digest(bytes)).eq_ignore_ascii_case(hash)
            }
            Some(Checksum::Sha256(hash)) => {
                hex::encode(Sha256::digest(bytes)).eq_ignore_ascii_case(hash)
            }
        }
    }
}

enum Checksum {
    Sha1(String),
    Sha256(String),
}

impl Checksum {
    fn as_str(&self) -> &str {
        match self {
            Self::Sha1(hash) | Self::Sha256(hash) => hash,
        }
    }
}

enum Response {
    Data(Vec<u8>, Option<String>),
    NotModified,
    Missing,
}

fn http() -> Result<Easy> {
    let mut request = Easy::new();
    request.connect_timeout(Duration::from_secs(15))?;
    request.timeout(Duration::from_secs(120))?;
    request.accept_encoding("")?;
    request.useragent(concat!("php-rs/", env!("CARGO_PKG_VERSION")))?;
    Ok(request)
}

fn cache_key(value: &str, extra: &str) -> String {
    let key: String = value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || byte == b'.' || extra.as_bytes().contains(&byte) {
                char::from(byte)
            } else {
                '-'
            }
        })
        .collect();
    if matches!(key.as_str(), "" | "." | "..") {
        hex::encode(Sha1::digest(value.as_bytes()))
    } else {
        key
    }
}

fn store(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("repository cache path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.persist(path)?;
    Ok(())
}
