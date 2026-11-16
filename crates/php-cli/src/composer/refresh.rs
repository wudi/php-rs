use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};
use url::Url;

use super::{
    Result,
    advisory::Policy,
    constraint::Constraint,
    install, lockfile,
    platform_install::Platform,
    repository::{self, Selection},
    update::{self, MutationOptions},
    version,
};

const SECTIONS: [&str; 2] = ["packages", "packages-dev"];

pub(super) fn run(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    mut install_options: install::Options,
    flags: MutationOptions,
) -> Result<ExitCode> {
    let mut scripts = install::scripts(root, manifest, &install_options)?;
    scripts.activate_installed_plugins(source, install_options.no_plugins)?;
    let status = scripts.dispatch("pre-update-cmd")?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    let path = lockfile::path_for_manifest(&install_options.project_manifest(root));
    if manifest["config"]["lock"] == false || !path.try_exists()? {
        eprintln!(
            "Cannot update lock file information without a lock file present. Run `composer update` to generate a lock file."
        );
        return Ok(ExitCode::from(3));
    }
    let mut lock = install::read_json(&path)?;
    let locked = versions(&lock)?;
    let minimum = manifest["minimum-stability"].as_str().unwrap_or("stable");
    let stability = update::stability_name(minimum).ok_or("invalid minimum-stability")?;
    let stability_flags = update::stability_flags(manifest, stability)?;
    let mut repository_flags = stability_flags.clone();
    for (name, version) in &locked {
        let value = update::version_stability(version);
        if value > stability {
            let flag = repository_flags.entry((*name).to_owned()).or_insert(value);
            *flag = (*flag).max(value);
        }
    }
    let mut policy = Policy::new(manifest, flags.no_blocking);
    // A metadata refresh keeps the selected versions, including versions with
    // known advisories. Repository-wide filter lists still apply.
    policy.block = false;
    let (repositories, advisories) = repository::load(
        root,
        source,
        manifest,
        install_options.no_cache,
        stability,
        &repository_flags,
        Selection::Refresh(&lock),
        &policy,
    )?;
    let mut selected = HashMap::new();
    let mut canonical = HashSet::new();
    for repository in &repositories {
        let mut names = HashSet::new();
        for package in &repository.packages {
            let Some(name) = package["name"].as_str() else {
                continue;
            };
            let Some(locked_version) = locked.get(name) else {
                continue;
            };
            if canonical.contains(name) || !repository.admits(name) {
                continue;
            }
            names.insert(name);
            if package["version"]
                .as_str()
                .and_then(version::normalize)
                .as_ref()
                != Some(locked_version)
            {
                continue;
            }
            selected.entry(name).or_insert(package.as_ref());
        }
        if repository.canonical {
            canonical.extend(names);
        }
    }
    for (name, version) in &locked {
        if !selected.contains_key(name) {
            eprintln!("No compatible repository entry for the locked version of {name}.");
            return Ok(ExitCode::from(2));
        }
        if advisories.blocks(name, &Constraint::exact(version.clone()), false, true) {
            eprintln!("The locked version of {name} is blocked by repository policy.");
            return Ok(ExitCode::from(2));
        }
    }
    let overrides = manifest["config"]["platform"]
        .as_object()
        .filter(|v| !v.is_empty());
    let mut resolved = lock.clone();
    for section in SECTIONS {
        for package in resolved[section]
            .as_array_mut()
            .expect("validated locked array")
        {
            if let Some(replacement) =
                selected.get(package["name"].as_str().expect("validated name"))
            {
                *package = update::package_lock_data(replacement);
            }
        }
    }
    if let Some(overrides) = overrides {
        resolved["platform-overrides"] = json!(overrides);
    } else {
        resolved
            .as_object_mut()
            .expect("validated lock")
            .remove("platform-overrides");
    }
    eprintln!("Updating dependencies");
    let resolved_root =
        super::root_package::enrich(root, manifest, install_options.root_version.as_deref());
    let manifest = resolved_root.as_ref();
    let index = lockfile::index(manifest, &resolved, true);
    if !lockfile::validate_graph(index, manifest, &resolved, true)
        || !validate_platform(manifest, &resolved, &install_options)
    {
        return Ok(ExitCode::from(2));
    }

    // Preserve original commits when a repository has moved or republished
    // an archive for the same normalized version.
    drop(locked);
    for section in SECTIONS {
        let original = lock[section]
            .as_array_mut()
            .expect("validated locked array");
        for (old, new) in original
            .iter_mut()
            .zip(resolved[section].as_array_mut().expect("locked array"))
        {
            if old != new {
                apply_mirrors(old, new);
            }
        }
    }
    split_production(manifest, &mut resolved);

    resolved["content-hash"] = json!(lockfile::content_hash(source)?);
    resolved["minimum-stability"] = json!(minimum.to_ascii_lowercase());
    resolved["stability-flags"] = json!(stability_flags);
    resolved["prefer-stable"] = json!(flags.prefer_stable || manifest["prefer-stable"] == true);
    resolved["prefer-lowest"] = json!(flags.prefer_lowest);
    resolved["platform"] = json!(update::manifest_platform_links(manifest, "require"));
    resolved["platform-dev"] = json!(update::manifest_platform_links(manifest, "require-dev"));
    resolved["plugin-api-version"] = json!("2.11.0");
    if !install_options.dry_run && lock != resolved {
        eprintln!("Writing lock file");
        update::write_lock(&path, &resolved)?;
    } else {
        eprintln!("Nothing to modify in lock file");
    }
    if flags.no_install {
        install_options.audit_locked(root, source, manifest, &resolved, &mut scripts)
    } else {
        install_options.validated_lock = true;
        install::install_locked(
            root,
            source,
            manifest,
            &resolved,
            install_options,
            &mut scripts,
            "post-update-cmd",
            None,
        )
    }
}

fn versions(lock: &Value) -> Result<HashMap<&str, String>> {
    let mut versions = HashMap::new();
    for section in SECTIONS {
        for package in lock[section]
            .as_array()
            .ok_or_else(|| format!("invalid lock field {section}"))?
        {
            let name = package["name"]
                .as_str()
                .filter(|name| install::valid_package_name(name))
                .ok_or("invalid locked package name")?;
            let normalized = package["version"]
                .as_str()
                .and_then(version::normalize)
                .ok_or_else(|| format!("invalid locked version for {name}"))?;
            if versions.insert(name, normalized).is_some() {
                return Err(format!("duplicate locked package {name}").into());
            }
        }
    }
    Ok(versions)
}

fn apply_mirrors(old: &Value, new: &mut Value) {
    let reference = old["source"]["reference"].as_str();
    if reference.is_none() || old["source"]["type"] != new["source"]["type"] {
        return;
    }
    let mut refreshed = old.clone();
    copy_fields(
        &mut refreshed["source"],
        &new["source"],
        &["url", "mirrors"],
    );
    if old["dist"]["type"] == new["dist"]["type"]
        && let Some(dist) = refreshed.get_mut("dist")
    {
        copy_fields(dist, &new["dist"], &["mirrors"]);
        if let (Some(reference), Some(url)) = (
            old["dist"]["reference"].as_str(),
            new["dist"]["url"].as_str(),
        ) && let Some(url) = mirror_with_reference(url, reference)
        {
            dist["url"] = json!(url);
        }
    }
    *new = refreshed;
}

fn copy_fields(old: &mut Value, new: &Value, fields: &[&str]) {
    let Some(old) = old.as_object_mut() else {
        return;
    };
    for &field in fields {
        if let Some(value) = new.get(field) {
            old.insert(field.into(), value.clone());
        } else {
            old.remove(field);
        }
    }
}

fn mirror_with_reference(url: &str, reference: &str) -> Option<String> {
    static COMMIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(/|sha=)[a-f0-9]{40}(/|$)").unwrap());
    let parsed = Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !matches!(
            parsed.host_str()?,
            "github.com"
                | "api.github.com"
                | "gitlab.com"
                | "www.gitlab.com"
                | "bitbucket.org"
                | "www.bitbucket.org"
        )
    {
        return None;
    }
    Some(
        COMMIT
            .replace_all(url, |captures: &regex::Captures<'_>| {
                format!("{}{reference}{}", &captures[1], &captures[2])
            })
            .into_owned(),
    )
}

fn validate_platform(manifest: &Value, lock: &Value, options: &install::Options) -> bool {
    let packages = SECTIONS
        .into_iter()
        .flat_map(|section| lock[section].as_array().into_iter().flatten());
    let platform = Platform::for_locked(manifest, lock, packages.clone());
    for package in packages {
        if let Some(links) = package["require"].as_object() {
            for (name, text) in links {
                if let Some(text) = text.as_str()
                    && let Some(failure) =
                        platform.failure(&name.to_ascii_lowercase(), text, &options.platform_filter)
                {
                    eprintln!(
                        "{} {} requires {name} {text} -> {failure}",
                        package["name"], package["version"]
                    );
                    return false;
                }
            }
        }
    }
    true
}

fn split_production(manifest: &Value, lock: &mut Value) {
    let mut production = std::mem::take(lock["packages"].as_array_mut().expect("locked array"));
    let mut dev = std::mem::take(lock["packages-dev"].as_array_mut().expect("locked array"));
    if manifest["require-dev"]
        .as_object()
        .is_none_or(|links| links.is_empty())
    {
        production.append(&mut dev);
    } else {
        let mut remaining = Vec::new();
        let mut names = HashSet::new();
        let mut cursor = 0;
        loop {
            while let Some(package) = production.get(cursor) {
                if let Some(links) = package["require"].as_object() {
                    names.extend(links.keys().map(|name| name.to_ascii_lowercase()));
                }
                cursor += 1;
            }
            for package in dev.drain(..) {
                let name = package["name"].as_str().expect("locked name");
                if names.contains(name) {
                    production.push(package);
                } else {
                    remaining.push(package);
                }
            }
            std::mem::swap(&mut dev, &mut remaining);
            if cursor == production.len() {
                break;
            }
        }
    }
    production.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    dev.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    lock["packages"] = json!(production);
    lock["packages-dev"] = json!(dev);
}
