use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::{
    Result,
    advisory::{Advisories, Policy},
    bump,
    constraint::{self, Constraint},
    cooldown::Blocking,
    install::{self, json_from_bytes, read_json, valid_package_name},
    lockfile::{self, is_platform},
    platform_install::{Filter, Platform},
    progress, refresh, repository, require, version,
};

#[derive(Default)]
struct Options {
    no_install: bool,
    no_blocking: bool,
    prefer_lowest: bool,
    prefer_stable: bool,
    patch_only: bool,
    root_reqs: bool,
    refresh: bool,
    bump_scope: Option<bump::Scope>,
    packages: Vec<String>,
    temporary: IndexMap<String, String>,
    dependencies: Dependencies,
    require: Option<require::Edit>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Dependencies {
    #[default]
    Listed,
    Transitive,
    All,
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut options = Options::default();
    let mut no_audit = false;
    let mut positional_constraints = IndexMap::new();
    let mut install_args = Vec::new();
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer update [package[:version] ...] [--with package:version] [--patch-only] [--root-reqs] [--lock] [--with-dependencies | --with-all-dependencies] [--no-install] [--dry-run] [--bump-after-update[=dev|no-dev|all]]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("--with-dependencies" | "-w") => {
                options.dependencies = options.dependencies.max(Dependencies::Transitive);
            }
            Some("--with-all-dependencies" | "-W") => options.dependencies = Dependencies::All,
            Some("--with") => {
                let value = args.next().ok_or("missing --with package constraint")?;
                let pair =
                    temporary_pair(value.to_str().ok_or("invalid --with package constraint")?)?;
                options.temporary.insert(pair.0, pair.1);
            }
            Some(value) if value.starts_with("--with=") => {
                let pair = temporary_pair(&value["--with=".len()..])?;
                options.temporary.insert(pair.0, pair.1);
            }
            Some("--lock" | "lock" | "nothing" | "mirrors") => options.refresh = true,
            Some("--patch-only") => options.patch_only = true,
            Some("--root-reqs") => options.root_reqs = true,
            Some("--no-install") => options.no_install = true,
            Some("--prefer-lowest") => options.prefer_lowest = true,
            Some("--prefer-stable") => options.prefer_stable = true,
            Some("--no-blocking" | "--no-security-blocking") => options.no_blocking = true,
            Some("--no-audit") => no_audit = true,
            Some("--bump-after-update") => {
                let mode =
                    args.next_if(|arg| arg.to_str().is_some_and(|arg| !arg.starts_with('-')));
                options.bump_scope = Some(bump::Scope::from_mode(
                    mode.as_deref().and_then(|arg| arg.to_str()),
                ));
            }
            Some(value) if value.starts_with("--bump-after-update=") => {
                options.bump_scope = Some(bump::Scope::from_mode(
                    value.split_once('=').map(|(_, mode)| mode),
                ));
            }
            Some(
                "--working-dir"
                | "-d"
                | "--prefer-install"
                | "--audit-format"
                | "--ignore-platform-req"
                | "--apcu-autoloader-prefix",
            ) => {
                install_args.push(arg);
                install_args.push(args.next().ok_or("missing update option value")?);
            }
            Some(value) if value.starts_with('-') && value != "--download-only" => {
                install_args.push(arg)
            }
            Some(value) if !value.starts_with('-') => {
                let value = value.trim();
                if value.contains([':', '=', ' ']) {
                    let (name, constraint) = temporary_pair(value)?;
                    options.packages.push(name.clone());
                    positional_constraints.insert(name, constraint);
                } else if valid_update_pattern(value) {
                    options.packages.push(value.to_ascii_lowercase());
                } else {
                    return Err(format!("invalid update package: {value}").into());
                }
            }
            _ => {
                return Err(format!("unsupported update option: {}", arg.to_string_lossy()).into());
            }
        }
    }
    options.temporary.extend(positional_constraints);
    let Some(mut install_options) = install::parse_options(install_args.into_iter())? else {
        return Ok(ExitCode::SUCCESS);
    };
    install_options.audit.for_update(no_audit)?;
    let root = install_options.directory.canonicalize()?;
    let manifest_path = install_options.project_manifest(&root);
    let source = fs::read(&manifest_path)?;
    let manifest = json_from_bytes(&manifest_path, &source)?;
    install_options.enable_config(&manifest)?;
    if options.refresh {
        if !options.packages.is_empty() || options.root_reqs {
            return Err("You cannot simultaneously update only a selection of packages and regenerate the lock file metadata.".into());
        }
        if !options.temporary.is_empty() || options.patch_only {
            return Err(
                "the Rust lock refresh does not accept temporary version constraints".into(),
            );
        }
        return refresh::run(
            &root,
            &source,
            &manifest,
            install_options,
            MutationOptions {
                no_install: options.no_install,
                no_blocking: options.no_blocking,
                prefer_stable: options.prefer_stable,
                prefer_lowest: options.prefer_lowest,
                ..MutationOptions::default()
            },
        );
    }
    if options.bump_scope.is_none()
        && let Some(mode) = manifest["config"]
            .get("bump-after-update")
            .filter(|mode| *mode != false)
    {
        options.bump_scope = Some(bump::Scope::from_mode(mode.as_str()));
    }
    resolve(
        &root,
        &source,
        &manifest,
        install_options,
        options,
        None,
        None,
    )
}

fn valid_update_pattern(name: &str) -> bool {
    name == "*" || is_platform(name) || valid_package_name(&name.replace('*', "x"))
}

fn temporary_pair(value: &str) -> Result<(String, String)> {
    let (name, constraint) = value.trim().split_once([':', '=', ' ']).ok_or_else(|| {
        format!("Option {value} is missing a version constraint, use e.g. {value}:^1.0")
    })?;
    if !valid_update_pattern(name) || constraint.trim().is_empty() {
        return Err(format!("invalid temporary package constraint: {value}").into());
    }
    Ok((name.to_ascii_lowercase(), constraint.trim().into()))
}

fn temporary_constraints(
    requested: &IndexMap<String, String>,
    requirements: &[&Link],
) -> Result<Option<BTreeMap<String, Link>>> {
    let mut constraints = BTreeMap::new();
    for (name, text) in requested {
        let parsed = parse_link(name, text, "")?;
        if name.contains('*') {
            let matcher = package_pattern(name)?;
            for requirement in requirements
                .iter()
                .filter(|link| matcher.is_match(&link.name))
            {
                if !parsed.constraint.intersects(&requirement.constraint) {
                    eprintln!(
                        "The temporary constraint \"{text}\" for \"{name}\" matching \"{}\" must be a subset of the constraint in your composer.json ({})",
                        requirement.name, requirement.text
                    );
                    return Ok(None);
                }
                let mut cloned = parsed.clone();
                cloned.name = requirement.name.clone();
                constraints.insert(requirement.name.clone(), cloned);
            }
        } else {
            if let Some(requirement) = requirements.iter().rev().find(|link| link.name == *name)
                && !parsed.constraint.intersects(&requirement.constraint)
            {
                eprintln!(
                    "The temporary constraint \"{text}\" for \"{name}\" must be a subset of the constraint in your composer.json ({})",
                    requirement.text
                );
                println!(
                    "Run `composer require {name}` or `composer require {name}:{text}` instead to replace the constraint"
                );
                return Ok(None);
            }
            constraints.insert(name.clone(), parsed);
        }
    }
    Ok(Some(constraints))
}

fn patch_constraints(lock: Option<&Value>) -> Result<BTreeMap<String, Constraint>> {
    static RELEASE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+").unwrap());

    let lock = lock
        .filter(|lock| {
            lock.get("packages")
                .is_some_and(|packages| !packages.is_null())
        })
        .ok_or("patch-only can only be used with a lock file present")?;
    let mut constraints = BTreeMap::new();
    for section in ["packages", "packages-dev"] {
        for package in lock[section]
            .as_array()
            .ok_or_else(|| format!("invalid lock file section: {section}"))?
        {
            let name = package["name"]
                .as_str()
                .filter(|name| valid_package_name(name))
                .ok_or("invalid locked package name")?;
            let version = package["version"]
                .as_str()
                .and_then(version::normalize)
                .ok_or_else(|| format!("invalid locked package version: {name}"))?;
            if !version::is_dev(&version)
                && let Some(release) = RELEASE.find(&version)
            {
                let range = format!("~{}", release.as_str());
                let constraint = Constraint::parse(&range)
                    .ok_or_else(|| format!("invalid patch range for {name}: {range}"))?;
                constraints.insert(name.to_ascii_lowercase(), constraint);
            }
        }
    }
    Ok(constraints)
}

pub(super) fn package_pattern(pattern: &str) -> Result<Regex> {
    let expression = regex::escape(pattern).replace(r"\*", ".*");
    Ok(Regex::new(&format!("^{expression}$"))?)
}

pub(super) fn resolve_and_install(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    options: install::Options,
    no_blocking: bool,
) -> Result<ExitCode> {
    resolve(
        root,
        source,
        manifest,
        options,
        Options {
            no_blocking,
            ..Options::default()
        },
        None,
        None,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "The solver entry point receives explicit project and repository settings"
)]
pub(super) fn select_project(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    name: &str,
    requirement: &str,
    stability: u8,
    install_options: &install::Options,
    no_blocking: bool,
) -> Result<Value> {
    let _progress_scope = progress::enter(install_options.progress_settings());
    let constraint = Constraint::parse(requirement)
        .ok_or_else(|| format!("invalid project constraint {name} {requirement}"))?;
    let policy = Policy::new(manifest, no_blocking);
    let cooldown = Blocking::new(
        manifest,
        policy.blocking_disabled() || install_options.no_cooldown,
    )?;
    let (repositories, advisories) = repository::load(
        root,
        source,
        manifest,
        install_options.no_cache,
        stability,
        &BTreeMap::new(),
        repository::Selection::Project {
            only_explicit_repositories: manifest.get("repositories").is_some(),
        },
        &policy,
    )?;
    let (mut pool, _) = load_pool(
        &repositories,
        &advisories,
        None,
        stability,
        &BTreeMap::new(),
        &[],
        false,
        false,
    )?;
    let requested = Link {
        name: name.into(),
        text: requirement.into(),
        constraint: constraint.clone(),
        reference: None,
        alias: None,
    };
    apply_cooldown(&mut pool, cooldown.as_ref(), [&requested], false)?;
    let platform = Platform::load(
        manifest,
        &json!({"platform-overrides": manifest["config"]["platform"]}),
        &[],
    );
    let candidate = pool.get(name).into_iter().flatten().find(|candidate| {
        candidate.exact.intersects(&constraint) && candidate.requires.iter().all(|link| {
            platform.failure(&link.name, &link.text, &install_options.platform_filter).is_none()
        })
    }).ok_or_else(|| format!("Could not find package {name} with version {requirement} compatible with your platform."))?;
    Ok(candidate.lock_data())
}

#[derive(Default)]
pub(super) struct MutationOptions {
    pub(super) no_install: bool,
    pub(super) no_blocking: bool,
    pub(super) prefer_lowest: bool,
    pub(super) prefer_stable: bool,
    pub(super) dependencies: Dependencies,
}

pub(super) struct Mutation {
    pub(super) options: MutationOptions,
    pub(super) no_update: bool,
    pub(super) packages: Vec<String>,
    pub(super) require: Option<require::Edit>,
}

pub(super) fn run_mutation(
    root: &Path,
    original: Option<&[u8]>,
    source: &[u8],
    install_options: install::Options,
    mut mutation: Mutation,
) -> Result<ExitCode> {
    let path = install_options.project_manifest(root);
    let manifest = json_from_bytes(&path, source)?;
    let lock_path = lockfile::path_for_manifest(&path);
    let dry_run = install_options.dry_run;
    let original_lock = if mutation.no_update || dry_run {
        None
    } else {
        read_optional(&lock_path)?
    };
    let locked = !mutation.no_update
        && manifest["config"]["lock"] != false
        && (original_lock.is_some() || (dry_run && lock_path.try_exists()?));
    if !locked {
        mutation.packages.clear();
    }
    if !dry_run && original != Some(source) {
        write_file(&path, source)?;
    }
    if mutation.no_update {
        return Ok(ExitCode::SUCCESS);
    }
    let committed = Cell::new(false);
    let flags = mutation.options;
    let result = resolve(
        root,
        source,
        &manifest,
        install_options,
        Options {
            packages: mutation.packages,
            no_install: flags.no_install,
            no_blocking: flags.no_blocking,
            prefer_stable: flags.prefer_stable,
            prefer_lowest: flags.prefer_lowest,
            dependencies: flags.dependencies,
            require: mutation.require,
            ..Options::default()
        },
        original,
        Some(&committed),
    );
    if !dry_run
        && !committed.get()
        && !matches!(&result, Ok(status) if *status == ExitCode::SUCCESS)
    {
        restore(&path, original)?;
        restore(&lock_path, original_lock.as_deref())?;
    }
    result
}

pub(super) fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn restore(path: &Path, original: Option<&[u8]>) -> io::Result<()> {
    if read_optional(path)?.as_deref() == original {
        return Ok(());
    }
    if let Some(original) = original {
        write_file(path, original)
    } else {
        fs::remove_file(path)
    }
}

pub(super) fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        let mode = fs::metadata(path).map_or(0o666, |metadata| metadata.permissions().mode());
        builder.permissions(fs::Permissions::from_mode(mode));
    }
    let mut temporary = builder.tempfile_in(
        path.parent()
            .expect("composer file has a project directory"),
    )?;
    temporary.write_all(bytes)?;
    temporary.persist(path)?;
    Ok(())
}

pub(super) fn recommend(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    install_options: &install::Options,
    options: &MutationOptions,
    edit: &mut require::Edit,
) -> Result<()> {
    let _progress_scope = progress::enter(install_options.progress_settings());
    let minimum = manifest["minimum-stability"].as_str().unwrap_or("stable");
    let stability = stability_name(minimum).ok_or("invalid minimum-stability")?;
    let flags = stability_flags(manifest, stability)?;
    let policy = Policy::new(manifest, options.no_blocking);
    let cooldown = Blocking::new(
        manifest,
        policy.blocking_disabled() || install_options.no_cooldown,
    )?;
    let (repositories, advisories) = repository::load(
        root,
        source,
        manifest,
        install_options.no_cache,
        stability,
        &flags,
        repository::Selection::Resolve,
        &policy,
    )?;
    let (mut pool, _) = load_pool(
        &repositories,
        &advisories,
        None,
        stability,
        &flags,
        &[],
        options.prefer_stable || manifest["prefer-stable"] == true,
        options.prefer_lowest,
    )?;
    let platform = Platform::load(
        manifest,
        &json!({"platform-overrides": manifest["config"]["platform"]}),
        &[],
    );
    let names: Vec<_> = edit.unresolved().map(str::to_owned).collect();
    if cooldown.is_some() {
        let requested: Vec<_> = names
            .iter()
            .map(|name| Link {
                name: name.clone(),
                text: "*".into(),
                constraint: Constraint::parse("*").expect("match all versions"),
                reference: None,
                alias: None,
            })
            .collect();
        apply_cooldown(&mut pool, cooldown.as_ref(), &requested, false)?;
    }
    for name in names {
        if let Some(pretty) = platform.effective_version(&name)
            && let Some(normalized) = version::normalize(pretty)
        {
            edit.set_recommendation(&name, pretty, &normalized);
            continue;
        }
        let candidate = pool
            .get(&name)
            .into_iter()
            .flatten()
            .find(|candidate| {
                candidate.requires.iter().all(|link| {
                    platform
                        .failure(&link.name, &link.text, &install_options.platform_filter)
                        .is_none()
                })
            })
            .ok_or_else(|| format!("no compatible version found for {name}"))?;
        let pretty = candidate.data["version"]
            .as_str()
            .expect("validated version");
        edit.set_recommendation(&name, pretty, &candidate.version);
    }
    Ok(())
}

fn resolve(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    install_options: install::Options,
    mut options: Options,
    plugin_source: Option<&[u8]>,
    committed: Option<&Cell<bool>>,
) -> Result<ExitCode> {
    let _progress_scope = progress::enter(install_options.progress_settings());
    let resolved_root =
        super::root_package::enrich(root, manifest, install_options.root_version.as_deref());
    let manifest = resolved_root.as_ref();
    let root_version = manifest["version"].as_str().ok_or("invalid root version")?;
    let root_package = Candidate::load(
        manifest,
        manifest["name"].as_str().unwrap_or("__root__"),
        root_version,
    )?;
    let root_dev = links(&manifest["require-dev"], &root_package.version)?;
    let requirements: Vec<_> = root_package.requires.iter().chain(&root_dev).collect();
    let Some(temporary) = temporary_constraints(&options.temporary, &requirements)? else {
        return Ok(ExitCode::FAILURE);
    };
    if options.root_reqs {
        let direct = root_package
            .requires
            .iter()
            .chain(root_dev.iter().filter(|_| !install_options.no_dev));
        if options.packages.is_empty() {
            options
                .packages
                .extend(direct.map(|link| link.name.clone()));
        } else {
            let direct: HashSet<_> = direct.map(|link| link.name.as_str()).collect();
            options
                .packages
                .retain(|name| direct.contains(name.as_str()));
        }
    }
    let project_manifest = install_options.project_manifest(root);
    let lock_path = lockfile::path_for_manifest(&project_manifest);
    let read_previous = || -> Result<Option<Value>> {
        if manifest["config"]["lock"].as_bool() == Some(false) || !lock_path.try_exists()? {
            return Ok(None);
        }
        if options.patch_only || !options.packages.is_empty() {
            Ok(Some(read_json(&lock_path)?))
        } else {
            Ok(read_json(&lock_path).ok())
        }
    };
    let (patch_lock, patch) = if options.patch_only {
        let lock = read_previous()?;
        let constraints = patch_constraints(lock.as_ref())?;
        (lock, constraints)
    } else {
        (None, BTreeMap::new())
    };
    let mut scripts = install::scripts(root, manifest, &install_options)?;
    let interactive = super::plugin::is_interactive(install_options.no_interaction);
    if let Some(previous_source) = plugin_source {
        scripts.reload_installed_plugins(previous_source, install_options.no_plugins)?;
    } else {
        scripts.activate_installed_plugins_interactive(
            source,
            install_options.no_plugins,
            interactive,
        )?;
    }
    let status = scripts.dispatch("pre-update-cmd")?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    // A pre-update-cmd script (e.g. MezzioInstaller\OptionalPackages::install) may
    // rewrite composer.json on disk; reload the manifest so the solver uses the
    // updated requirements and scripts.
    let updated_manifest = if !install_options.dry_run
        && let Ok(disk_source) = fs::read(&project_manifest)
        && disk_source != source
    {
        let parsed = json_from_bytes(&project_manifest, &disk_source)?;
        let enriched =
            super::root_package::enrich(root, &parsed, install_options.root_version.as_deref())
                .into_owned();
        Some((disk_source, enriched))
    } else {
        None
    };
    let (source, manifest) = match &updated_manifest {
        Some((new_source, new_manifest)) => (new_source.as_slice(), new_manifest),
        None => (source, manifest),
    };
    let (root_package, root_dev, temporary) = if updated_manifest.is_some() {
        let root_version = manifest["version"].as_str().ok_or("invalid root version")?;
        let rp = Candidate::load(
            manifest,
            manifest["name"].as_str().unwrap_or("__root__"),
            root_version,
        )?;
        let rd = links(&manifest["require-dev"], &rp.version)?;
        let reqs: Vec<_> = rp.requires.iter().chain(&rd).collect();
        let Some(temp) = temporary_constraints(&options.temporary, &reqs)? else {
            return Ok(ExitCode::FAILURE);
        };
        // Rebuild scripts against the updated manifest while keeping active plugins.
        scripts = install::scripts(root, manifest, &install_options)?;
        scripts.activate_installed_plugins_interactive(
            source,
            install_options.no_plugins,
            interactive,
        )?;
        (rp, rd, temp)
    } else {
        (root_package, root_dev, temporary)
    };
    let requirements: Vec<_> = root_package.requires.iter().chain(&root_dev).collect();
    let previous = if options.patch_only {
        patch_lock
    } else {
        read_previous()?
    };
    if previous.is_none() && !options.packages.is_empty() {
        eprintln!(
            "Cannot update only a partial set of packages without a lock file present. Run `composer update` to generate a lock file."
        );
        return Ok(ExitCode::from(3));
    }
    let minimum = manifest["minimum-stability"].as_str().unwrap_or("stable");
    let stability = stability_name(minimum).ok_or("invalid minimum-stability")?;
    let prefer_stable =
        options.prefer_stable || manifest["prefer-stable"].as_bool().unwrap_or(false);
    let mut flags = stability_flags(manifest, stability)?;
    for (name, text) in &options.temporary {
        insert_stability_flag(&mut flags, name, text, stability);
    }
    let policy = Policy::new(manifest, options.no_blocking);
    let cooldown = Blocking::new(
        manifest,
        policy.blocking_disabled() || install_options.no_cooldown,
    )?;
    let selection = previous
        .as_ref()
        .filter(|_| !options.packages.is_empty())
        .map_or(
            repository::Selection::Resolve,
            repository::Selection::Partial,
        );
    let (repositories, advisories) =
        super::download::run_with_download_hooks(Some(&mut scripts), |hook| {
            repository::load_with_hooks(
                root,
                source,
                manifest,
                install_options.no_cache,
                stability,
                &flags,
                selection,
                &policy,
                hook.cloned(),
            )
        })?;
    let root_aliases: Vec<&Link> = requirements
        .iter()
        .copied()
        .chain(temporary.values())
        .filter(|link| link.alias.is_some())
        .collect();
    let (mut pool, skipped_stability) = load_pool(
        &repositories,
        &advisories,
        previous.as_ref(),
        stability,
        &flags,
        &root_aliases,
        prefer_stable,
        options.prefer_lowest,
    )?;
    let overrides = manifest
        .pointer("/config/platform")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let platform = Platform::load(manifest, &json!({"platform-overrides": &overrides}), &[]);
    if let Some(previous) = &previous
        && !options.packages.is_empty()
    {
        let scope = PartialUpdate {
            previous,
            patterns: &options.packages,
            dependencies: options.dependencies,
            requirements: &requirements,
            minimum: stability,
            flags: &flags,
        };
        scope.pin_unchanged(&mut pool, &advisories)?;
    }
    if !temporary.is_empty() || !patch.is_empty() {
        for versions in pool.values_mut() {
            versions.retain(|candidate| {
                let temp_ok = temporary
                    .get(&candidate.name)
                    .is_none_or(|link| candidate.provides(link))
                    && candidate
                        .provides
                        .iter()
                        .chain(&candidate.replaces)
                        .all(|link| {
                            temporary
                                .get(&link.name)
                                .is_none_or(|temp| temp.constraint.intersects(&link.constraint))
                        });
                let patch_ok = std::iter::once(candidate.name.as_str())
                    .chain(
                        candidate
                            .provides
                            .iter()
                            .chain(&candidate.replaces)
                            .map(|link| link.name.as_str()),
                    )
                    .all(|name| {
                        patch
                            .get(name)
                            .is_none_or(|constraint| constraint.intersects(&candidate.exact))
                    });
                temp_ok && patch_ok
            });
        }
    }
    let cooldown_removed = apply_cooldown(
        &mut pool,
        cooldown.as_ref(),
        requirements.iter().copied(),
        true,
    )?;
    let mut state = State::default();
    let solver = Solver::new(
        &pool,
        &root_package,
        &root_dev,
        platform,
        &install_options.platform_filter,
    );
    let solve_spinner = if progress::is_active() {
        Some(progress::Spinner::start("Resolving dependencies"))
    } else {
        eprintln!("Updating dependencies");
        None
    };
    let result = solver
        .root
        .conflicts
        .iter()
        .find(|link| {
            !solver.filter.ignores(&link.name)
                && solver
                    .platform
                    .matches_version(&link.name, &link.constraint)
        })
        .map_or_else(
            || solver.solve(&mut state),
            |link| {
                Err(SolveFailure {
                    requester: "Root composer.json".into(),
                    link,
                    conflict_with: Some(format!("{} {}", link.name, link.text)),
                    conflict_set: HashSet::new(),
                })
            },
        );
    if let Err(failure) = result {
        if let Some(spinner) = solve_spinner {
            spinner.clear();
        }
        report_solve_failure(
            &failure,
            &solver,
            &advisories,
            &cooldown_removed,
            &skipped_stability,
        );
        return Ok(ExitCode::from(2));
    }
    if let Some(spinner) = solve_spinner {
        let count = state.selected.len();
        let noun = if count == 1 {
            "dependency"
        } else {
            "dependencies"
        };
        spinner.finish_with(format!("Resolved {count} {noun}"));
    }
    let production = solver.production(&state);
    let mut packages = Vec::new();
    let mut dev_packages = Vec::new();
    let mut aliases = Vec::new();
    for candidate in state.selected.values() {
        let package = candidate.lock_data();
        if production.contains(candidate.name.as_str()) {
            packages.push(package);
        } else {
            dev_packages.push(package);
        }
        if let Some((alias_pretty, alias_normalized)) = &candidate.root_alias {
            aliases.push(json!({
                "package": candidate.name,
                "version": candidate.version,
                "alias": alias_pretty,
                "alias_normalized": alias_normalized,
            }));
        }
    }
    let mut lock = json!({
        "_readme": [
            "This file locks the dependencies of your project to a known state",
            "Read more about it at https://getcomposer.org/doc/01-basic-usage.md#installing-dependencies",
            "This file is @generated automatically"
        ],
        "content-hash": lockfile::content_hash(source)?,
        "packages": packages,
        "packages-dev": dev_packages,
        "aliases": aliases,
        "minimum-stability": minimum.to_ascii_lowercase(),
        "stability-flags": flags,
        "prefer-stable": prefer_stable,
        "prefer-lowest": options.prefer_lowest,
        "platform": manifest_platform_links(manifest, "require"),
        "platform-dev": manifest_platform_links(manifest, "require-dev"),
        "plugin-api-version": "2.11.0",
    });
    if !overrides.is_empty() {
        lock["platform-overrides"] = Value::Object(overrides);
    }
    let finalized = options
        .require
        .as_mut()
        .map(|edit| edit.finalize(source, &lock, &solver.platform))
        .transpose()?
        .flatten();
    let finalized_manifest;
    let (source, manifest) = if let Some(finalized) = &finalized {
        finalized_manifest = json_from_bytes(&project_manifest, finalized)?;
        lock["content-hash"] = json!(lockfile::content_hash(finalized)?);
        lock["stability-flags"] = json!(stability_flags(&finalized_manifest, stability)?);
        for (section, field) in [("require", "platform"), ("require-dev", "platform-dev")] {
            lock[field] = json!(manifest_platform_links(&finalized_manifest, section));
        }
        if !install_options.dry_run {
            write_file(&project_manifest, finalized)?;
        }
        (finalized.as_slice(), &finalized_manifest)
    } else {
        (source, manifest)
    };
    if !install_options.dry_run
        && manifest["config"]["lock"].as_bool() != Some(false)
        && !read_json(&lock_path).is_ok_and(|current| current == lock)
    {
        eprintln!("Writing lock file");
        write_lock(&lock_path, &lock)?;
    }
    let dry_run = install_options.dry_run;
    let status = if options.no_install {
        if let Some(committed) = committed {
            committed.set(true);
        }
        install_options.audit_locked(root, source, manifest, &lock, &mut scripts)
    } else {
        install::install_locked(
            root,
            source,
            manifest,
            &lock,
            install_options,
            &mut scripts,
            "post-update-cmd",
            committed,
        )
    }?;
    if status == ExitCode::SUCCESS
        && let Some(scope) = options.bump_scope
    {
        return bump::after_update(root, previous.as_ref(), &lock, scope, dry_run);
    }
    Ok(status)
}

pub(super) fn manifest_platform_links(manifest: &Value, section: &str) -> Map<String, Value> {
    manifest[section]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| is_platform(name))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
        .collect()
}

pub(super) fn write_lock(destination: &Path, lock: &Value) -> Result<()> {
    let bytes = super::metadata::format_lock(lock)?;
    write_file(destination, &bytes)?;
    Ok(())
}

#[derive(Clone)]
struct Link {
    name: String,
    text: String,
    constraint: Constraint,
    reference: Option<String>,
    alias: Option<(String, String)>,
}

fn parse_link(name: &str, text: &str, self_version: &str) -> Result<Link> {
    let (source_raw, alias_raw) = constraint::split_inline_alias(text);
    let (cleaned, reference) = constraint::split_reference(source_raw);
    let trimmed = cleaned.trim();
    let constraint = if trimmed == "self.version" {
        Constraint::exact(self_version.to_owned())
    } else {
        Constraint::parse(trimmed).ok_or_else(|| format!("invalid constraint {name} {text}"))?
    };
    let alias = if let Some(alias_pretty) = alias_raw {
        let alias_normalized = version::normalize(alias_pretty)
            .ok_or_else(|| format!("invalid inline alias {name} {text}"))?;
        Some((alias_pretty.to_owned(), alias_normalized))
    } else {
        None
    };
    Ok(Link {
        name: name.to_ascii_lowercase(),
        text: text.into(),
        constraint,
        reference,
        alias,
    })
}

fn links(value: &Value, version: &str) -> Result<Vec<Link>> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            let text = value
                .as_str()
                .ok_or("package constraint must be a string")?;
            parse_link(name, text, version)
        })
        .collect()
}

type PendingLink<'a> = (
    Option<&'a str>,
    String,
    &'a Link,
    Vec<&'a Candidate<'a>>,
    HashSet<&'a str>,
);

struct Candidate<'a> {
    data: &'a Value,
    required_publication_source: Option<&'a str>,
    pinned: bool,
    name: String,
    version: String,
    exact: Constraint,
    aliases: Vec<(String, String, Constraint)>,
    root_alias: Option<(String, String)>,
    requires: Vec<Link>,
    provides: Vec<Link>,
    replaces: Vec<Link>,
    conflicts: Vec<Link>,
}

impl<'a> Candidate<'a> {
    fn load(data: &'a Value, name: &str, pretty: &str) -> Result<Self> {
        let normalized = version::normalize(pretty)
            .ok_or_else(|| format!("invalid package version {name} {pretty}"))?;
        let mut aliases = Vec::new();
        if let Some(branch_aliases) = data
            .get("extra")
            .and_then(|e| e.get("branch-alias"))
            .and_then(Value::as_object)
            && let Some(alias_pretty) = branch_aliases
                .get(pretty)
                .or_else(|| branch_aliases.get(&normalized))
                .and_then(Value::as_str)
            && let Some(alias_norm) = version::normalize(alias_pretty)
        {
            aliases.push((
                alias_pretty.to_owned(),
                alias_norm.clone(),
                Constraint::exact(alias_norm),
            ));
        }
        Ok(Self {
            data,
            required_publication_source: None,
            pinned: false,
            name: name.to_ascii_lowercase(),
            exact: Constraint::exact(normalized.clone()),
            aliases,
            root_alias: None,
            requires: links(&data["require"], &normalized)?,
            provides: links(&data["provide"], &normalized)?,
            replaces: links(&data["replace"], &normalized)?,
            conflicts: links(&data["conflict"], &normalized)?,
            version: normalized,
        })
    }

    fn matches_reference(&self, reference: Option<&str>) -> bool {
        let Some(expected) = reference else {
            return true;
        };
        let source_ref = self.data["source"]["reference"].as_str();
        let dist_ref = self.data["dist"]["reference"].as_str();
        [source_ref, dist_ref]
            .into_iter()
            .flatten()
            .any(|actual| actual == expected || actual.starts_with(expected))
    }

    fn provides(&self, requirement: &Link) -> bool {
        let direct = self.name == requirement.name
            && self.matches_reference(requirement.reference.as_deref())
            && (self.exact.intersects(&requirement.constraint)
                || self
                    .aliases
                    .iter()
                    .any(|(_, _, alias)| alias.intersects(&requirement.constraint)));
        direct
            || self.provides.iter().chain(&self.replaces).any(|link| {
                link.name == requirement.name && link.constraint.intersects(&requirement.constraint)
            })
    }

    fn conflicts(&self, other: &Self) -> bool {
        self.conflicts.iter().any(|link| other.provides(link))
            || other.conflicts.iter().any(|link| self.provides(link))
            || self.replaces.iter().any(|link| link.name == other.name)
            || other.replaces.iter().any(|link| link.name == self.name)
    }

    fn lock_data(&self) -> Value {
        package_lock_data(self.data)
    }
}

pub(super) fn package_lock_data(data: &Value) -> Value {
    let mut package = data.as_object().expect("validated package").clone();
    package.retain(|key, value| {
        !matches!(key.as_str(), "version_normalized" | "installation-source")
            && !value.is_null()
            && !value.as_array().is_some_and(Vec::is_empty)
            && !value.as_object().is_some_and(Map::is_empty)
    });
    for field in ["description", "homepage"] {
        if package.get(field).is_some_and(|value| {
            value
                .as_str()
                .is_none_or(|text| text.is_empty() || text == "0")
        }) {
            package.remove(field);
        }
    }
    for field in ["abandoned", "default-branch"] {
        if package.get(field) == Some(&Value::Bool(false)) {
            package.remove(field);
        }
    }
    if let Some(keywords) = package.get_mut("keywords").and_then(Value::as_array_mut) {
        keywords.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
    }
    package.entry("type").or_insert(json!("library"));
    Value::Object(package)
}

type Pool<'a> = HashMap<String, Vec<Candidate<'a>>>;

#[allow(
    clippy::too_many_arguments,
    reason = "The solver entry point receives explicit project and repository settings"
)]
fn load_pool<'a>(
    repositories: &'a [repository::Repository<'_>],
    advisories: &Advisories,
    previous: Option<&Value>,
    minimum: u8,
    flags: &BTreeMap<String, u8>,
    root_aliases: &[&Link],
    prefer_stable: bool,
    prefer_lowest: bool,
) -> Result<(Pool<'a>, HashMap<String, Vec<String>>)> {
    let pinned_versions: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|lock| {
            ["packages", "packages-dev"]
                .into_iter()
                .flat_map(|section| lock[section].as_array().into_iter().flatten())
        })
        .filter_map(|package| {
            Some((
                package["name"].as_str()?,
                version::normalize(package["version"].as_str()?)?,
            ))
        })
        .collect();
    let mut pool = Pool::new();
    let mut skipped_stability = HashMap::<String, Vec<String>>::new();
    let mut canonical = HashSet::new();
    for repository in repositories {
        let mut names = HashSet::new();
        for entry in &repository.packages {
            let entry = entry.as_ref();
            let name = entry["name"]
                .as_str()
                .filter(|name| valid_package_name(name))
                .ok_or("invalid repository package name")?;
            let pretty = entry["version"]
                .as_str()
                .ok_or("repository package has no version")?;
            let key = name.to_ascii_lowercase();
            if canonical.contains(&key) || !repository.admits(&key) {
                continue;
            }
            names.insert(key.clone());
            let mut candidate = Candidate::load(entry, name, pretty)?;
            candidate.required_publication_source =
                repository.required_publication_source.as_deref();
            for alias_link in root_aliases {
                if alias_link.name == key
                    && candidate.matches_reference(alias_link.reference.as_deref())
                    && candidate.exact.intersects(&alias_link.constraint)
                    && let Some((alias_pretty, alias_norm)) = &alias_link.alias
                {
                    candidate.root_alias = Some((alias_pretty.clone(), alias_norm.clone()));
                    candidate.aliases.push((
                        alias_pretty.clone(),
                        alias_norm.clone(),
                        Constraint::exact(alias_norm.clone()),
                    ));
                }
            }
            let allowed_stability = flags.get(&key).copied().unwrap_or(minimum);
            let candidate_stability = version_stability(&candidate.version);
            let alias_stability = candidate
                .aliases
                .iter()
                .map(|(_, norm, _)| version_stability(norm))
                .min();
            let effective_stability = alias_stability
                .map(|s| s.min(candidate_stability))
                .unwrap_or(candidate_stability);
            if effective_stability > allowed_stability {
                skipped_stability
                    .entry(key)
                    .or_default()
                    .push(pretty.to_owned());
                continue;
            }
            let locked = pinned_versions.get(candidate.name.as_str()) == Some(&candidate.version);
            if advisories.blocks(&candidate.name, &candidate.exact, locked, false) {
                continue;
            }
            let versions = pool.entry(key).or_default();
            if !versions
                .iter()
                .any(|previous| previous.version == candidate.version)
            {
                versions.push(candidate);
            }
        }
        if repository.canonical {
            canonical.extend(names);
        }
    }
    for versions in pool.values_mut() {
        versions.sort_by(|a, b| {
            let version_order = php_engine::builtins::funcs::version_cmp(
                a.version.as_bytes(),
                b.version.as_bytes(),
            )
            .cmp(&0);
            let stability_order = if prefer_stable {
                version_stability(&a.version).cmp(&version_stability(&b.version))
            } else {
                std::cmp::Ordering::Equal
            };
            stability_order.then(if prefer_lowest {
                version_order
            } else {
                version_order.reverse()
            })
        });
    }
    Ok((pool, skipped_stability))
}

fn apply_cooldown<'a>(
    pool: &mut Pool<'_>,
    cooldown: Option<&Blocking<'_>>,
    requested: impl IntoIterator<Item = &'a Link>,
    transitive: bool,
) -> Result<HashMap<String, HashMap<String, Constraint>>> {
    let mut removed = HashMap::<String, HashMap<String, Constraint>>::new();
    let Some(cooldown) = cooldown else {
        return Ok(removed);
    };
    let mut pending: Vec<_> = requested.into_iter().collect();
    let mut seen = HashSet::new();
    while let Some(link) = pending.pop() {
        for candidate in pool.get(&link.name).into_iter().flatten() {
            if !candidate.provides(link) || !seen.insert((&candidate.name, &candidate.version)) {
                continue;
            }
            if transitive {
                pending.extend(&candidate.requires);
            }
            if !candidate.pinned
                && cooldown.blocks(
                    &candidate.name,
                    &candidate.version,
                    &candidate.exact,
                    candidate.data,
                    candidate.required_publication_source,
                )?
            {
                removed
                    .entry(candidate.name.clone())
                    .or_default()
                    .insert(candidate.version.clone(), candidate.exact.clone());
            }
        }
    }
    for (name, versions) in &removed {
        if let Some(candidates) = pool.get_mut(name) {
            candidates.retain(|candidate| !versions.contains_key(&candidate.version));
        }
    }
    Ok(removed)
}

struct PartialUpdate<'data, 'scope> {
    previous: &'data Value,
    patterns: &'scope [String],
    dependencies: Dependencies,
    requirements: &'scope [&'scope Link],
    minimum: u8,
    flags: &'scope BTreeMap<String, u8>,
}

impl<'data> PartialUpdate<'data, '_> {
    fn pin_unchanged(&self, pool: &mut Pool<'data>, advisories: &Advisories) -> Result<()> {
        let mut locked = BTreeMap::new();
        for section in ["packages", "packages-dev"] {
            for package in self.previous[section]
                .as_array()
                .ok_or("invalid partial update lock file")?
            {
                let name = package["name"]
                    .as_str()
                    .filter(|name| valid_package_name(name))
                    .ok_or("invalid locked package name")?;
                let version = package["version"]
                    .as_str()
                    .ok_or("locked package has no version")?;
                let candidate = Candidate::load(package, name, version)?;
                locked.insert(candidate.name.clone(), candidate);
            }
        }

        let mut unlocked = BTreeSet::new();
        for pattern in self.patterns {
            let matcher = package_pattern(pattern)?;
            unlocked.extend(locked.keys().filter(|name| matcher.is_match(name)).cloned());
            unlocked.extend(
                self.requirements
                    .iter()
                    .filter(|link| !is_platform(&link.name) && matcher.is_match(&link.name))
                    .map(|link| link.name.clone()),
            );
            if !locked.keys().any(|name| matcher.is_match(name))
                && !self
                    .requirements
                    .iter()
                    .any(|link| !is_platform(&link.name) && matcher.is_match(&link.name))
            {
                if self
                    .requirements
                    .iter()
                    .any(|link| is_platform(&link.name) && matcher.is_match(&link.name))
                {
                    eprintln!(
                        "Pattern \"{pattern}\" listed for update matches platform packages, but these cannot be updated by Composer."
                    );
                } else if pattern.contains('*') {
                    eprintln!(
                        "Pattern \"{pattern}\" listed for update does not match any locked packages."
                    );
                } else {
                    eprintln!("Package \"{pattern}\" listed for update is not locked.");
                }
            }
        }

        let mut replacers = HashMap::<&str, Vec<&str>>::new();
        for candidate in locked.values() {
            for replacement in &candidate.replaces {
                replacers
                    .entry(replacement.name.as_str())
                    .or_default()
                    .push(candidate.name.as_str());
            }
        }
        let protected: HashSet<_> = if self.dependencies == Dependencies::Transitive {
            self.requirements
                .iter()
                .flat_map(|link| {
                    std::iter::once(link.name.as_str()).chain(
                        replacers
                            .get(link.name.as_str())
                            .into_iter()
                            .flatten()
                            .copied(),
                    )
                })
                .collect()
        } else {
            HashSet::new()
        };
        if self.dependencies != Dependencies::Listed {
            let mut pending: Vec<_> = unlocked.iter().cloned().collect();
            let mut warned = HashSet::new();
            while let Some(name) = pending.pop() {
                for candidate in pool.get(&name).into_iter().flatten().filter(|candidate| {
                    self.requirements
                        .iter()
                        .filter(|link| link.name == name)
                        .all(|link| candidate.provides(link))
                }) {
                    for link in candidate.requires.iter().chain(&candidate.replaces) {
                        if is_platform(&link.name) {
                            continue;
                        }
                        let related = replacers
                            .get(link.name.as_str())
                            .into_iter()
                            .flatten()
                            .copied()
                            .chain(std::iter::once(link.name.as_str()));
                        for dependency in related {
                            if unlocked.contains(dependency) {
                                continue;
                            }
                            if protected.contains(dependency) {
                                if warned.insert(dependency.to_owned()) {
                                    eprintln!(
                                        "Dependency {dependency} is also a root requirement. Package has not been listed as an update argument, so keeping locked at old version. Use --with-all-dependencies (-W) to include root dependencies."
                                    );
                                }
                            } else {
                                unlocked.insert(dependency.to_owned());
                                pending.push(dependency.to_owned());
                            }
                        }
                    }
                }
            }
        }

        for (name, mut candidate) in locked {
            if unlocked.contains(&name) {
                continue;
            }
            let allowed = self.flags.get(&name).copied().unwrap_or(self.minimum);
            if version_stability(&candidate.version) <= allowed
                && !advisories.blocks(&candidate.name, &candidate.exact, true, true)
            {
                candidate.pinned = true;
                pool.insert(name, vec![candidate]);
            } else {
                pool.remove(&name);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct State<'a> {
    selected: BTreeMap<&'a str, &'a Candidate<'a>>,
}

struct Solver<'a> {
    pool: &'a Pool<'a>,
    providers: HashMap<&'a str, Vec<&'a Candidate<'a>>>,
    root: &'a Candidate<'a>,
    root_dev: &'a [Link],
    platform: Platform,
    filter: &'a Filter,
}

struct SolveFailure<'a> {
    requester: String,
    link: &'a Link,
    conflict_with: Option<String>,
    conflict_set: HashSet<&'a str>,
}

fn report_solve_failure(
    failure: &SolveFailure<'_>,
    solver: &Solver<'_>,
    advisories: &Advisories,
    cooldown_removed: &HashMap<String, HashMap<String, Constraint>>,
    skipped_stability: &HashMap<String, Vec<String>>,
) {
    let requirement = failure.link;
    eprintln!("Your requirements could not be resolved to an installable set of packages.");
    eprintln!();
    eprintln!("  Problem 1");
    if let Some(conflict) = &failure.conflict_with {
        eprintln!("    - {} conflicts with {conflict}.", failure.requester);
        return;
    }
    if is_platform(&requirement.name)
        && let Some(reason) =
            solver
                .platform
                .failure(&requirement.name, &requirement.text, solver.filter)
    {
        eprintln!(
            "    - {} requires {} {} -> {reason}.",
            failure.requester, requirement.name, requirement.text
        );
        return;
    }
    let ids = advisories.affecting(&requirement.name, &requirement.constraint);
    if !ids.is_empty() {
        eprintln!(
            "    - {} requires {} {} -> found {} but these were not loaded, because they are affected by security advisories ({}).",
            failure.requester,
            requirement.name,
            requirement.text,
            requirement.name,
            ids.join(", ")
        );
        return;
    }
    if cooldown_removed
        .get(&requirement.name)
        .is_some_and(|versions| {
            versions
                .values()
                .any(|version| version.intersects(&requirement.constraint))
        })
    {
        eprintln!(
            "    - {} requires {} {} -> Versions of {} matching the requirement are still in the cooldown period configured in \"policy.cooldown\". Use --no-cooldown to bypass this policy.",
            failure.requester, requirement.name, requirement.text, requirement.name
        );
        return;
    }
    if let Some(candidates) = solver.pool.get(&requirement.name)
        && !candidates.is_empty()
    {
        let versions: Vec<&str> = candidates
            .iter()
            .filter_map(|c| c.data["version"].as_str())
            .take(8)
            .collect();
        let matching = candidates.iter().any(|c| c.provides(requirement));
        if matching {
            eprintln!(
                "    - {} requires {} {} -> satisfiable by {}[{}] but conflicts with another requirement or selected package.",
                failure.requester,
                requirement.name,
                requirement.text,
                requirement.name,
                versions.join(", ")
            );
        } else {
            eprintln!(
                "    - {} requires {} {} -> found {}[{}] but it does not match the constraint.",
                failure.requester,
                requirement.name,
                requirement.text,
                requirement.name,
                versions.join(", ")
            );
        }
        return;
    }
    if let Some(skipped) = skipped_stability.get(&requirement.name)
        && !skipped.is_empty()
    {
        let mut versions = skipped.clone();
        versions.sort();
        versions.dedup();
        eprintln!(
            "    - {} requires {} {} -> found {}[{}] but it does not match your minimum-stability.",
            failure.requester,
            requirement.name,
            requirement.text,
            requirement.name,
            versions.join(", ")
        );
        return;
    }
    eprintln!(
        "    - {} requires {} {} -> could not be found in any version, there may be a typo in the package name.",
        failure.requester, requirement.name, requirement.text
    );
}

impl<'a> Solver<'a> {
    fn new(
        pool: &'a Pool<'a>,
        root: &'a Candidate<'a>,
        root_dev: &'a [Link],
        platform: Platform,
        filter: &'a Filter,
    ) -> Self {
        let mut providers: HashMap<&'a str, Vec<&'a Candidate<'a>>> = HashMap::new();
        for versions in pool.values() {
            for candidate in versions {
                // Pre-filter candidates that fail static platform/root checks so the solver
                // never wastes branches selecting an intrinsically uninstallable version.
                let platform_ok = candidate.requires.iter().all(|req| {
                    !is_platform(&req.name)
                        || platform.failure(&req.name, &req.text, filter).is_none()
                });
                if !platform_ok
                    || candidate.conflicts(root)
                    || candidate.conflicts.iter().any(|link| {
                        !filter.ignores(&link.name)
                            && platform.matches_version(&link.name, &link.constraint)
                    })
                {
                    continue;
                }
                providers
                    .entry(candidate.name.as_str())
                    .or_default()
                    .push(candidate);
                for link in candidate.provides.iter().chain(&candidate.replaces) {
                    if link.name != candidate.name && !is_platform(&link.name) {
                        let list = providers.entry(link.name.as_str()).or_default();
                        if !list.iter().any(|c| std::ptr::eq(*c, candidate)) {
                            list.push(candidate);
                        }
                    }
                }
            }
        }
        Self {
            pool,
            providers,
            root,
            root_dev,
            platform,
            filter,
        }
    }

    fn satisfied(&self, state: &State<'a>, link: &Link) -> bool {
        (is_platform(&link.name)
            && self
                .platform
                .failure(&link.name, &link.text, self.filter)
                .is_none())
            || self.root.provides(link)
            || state
                .selected
                .get(link.name.as_str())
                .is_some_and(|candidate| candidate.provides(link))
            || state.selected.values().any(|candidate| {
                (!candidate.provides.is_empty() || !candidate.replaces.is_empty())
                    && candidate.provides(link)
            })
    }

    fn solve(&self, state: &mut State<'a>) -> std::result::Result<(), SolveFailure<'a>> {
        let root_links = self
            .root
            .requires
            .iter()
            .chain(self.root_dev)
            .map(|link| (None, "Root composer.json".to_owned(), link));
        let pkg_links = state.selected.values().flat_map(|candidate| {
            let pretty = candidate.data["version"]
                .as_str()
                .unwrap_or(&candidate.version);
            let label = format!("{} {}", candidate.name, pretty);
            let owner = Some(candidate.name.as_str());
            candidate
                .requires
                .iter()
                .map(move |link| (owner, label.clone(), link))
        });

        let mut next: Option<PendingLink<'a>> = None;

        for (owner, requester, link) in root_links
            .chain(pkg_links)
            .filter(|(_, _, link)| !self.satisfied(state, link))
        {
            let mut choices = Vec::new();
            let mut blockers: HashSet<&'a str> = HashSet::new();
            if let Some(pkg) = owner {
                blockers.insert(pkg);
            }
            if let Some(selected) = state.selected.get(link.name.as_str()) {
                blockers.insert(selected.name.as_str());
            }
            if !is_platform(&link.name)
                && let Some(candidates) = self.providers.get(link.name.as_str())
            {
                for &candidate in candidates {
                    if !candidate.provides(link) {
                        continue;
                    }
                    if state.selected.contains_key(candidate.name.as_str()) {
                        blockers.insert(candidate.name.as_str());
                        continue;
                    }
                    if let Some(conflict) = state
                        .selected
                        .values()
                        .find(|other| candidate.conflicts(other))
                    {
                        blockers.insert(conflict.name.as_str());
                        continue;
                    }
                    choices.push(candidate);
                }
            }
            // Fail-first: if any unsatisfied requirement has zero viable providers,
            // no further assignment in this subtree can ever satisfy it.
            if choices.is_empty() {
                return Err(SolveFailure {
                    requester,
                    link,
                    conflict_with: None,
                    conflict_set: blockers,
                });
            }
            if next
                .as_ref()
                .is_none_or(|(_, _, _, previous, _)| choices.len() < previous.len())
            {
                let is_unit = choices.len() == 1;
                next = Some((owner, requester, link, choices, blockers));
                if is_unit {
                    // Continue scanning only to catch immediate dead ends (choices.is_empty()).
                }
            }
        }

        let Some((_owner, requester, link, choices, blockers)) = next else {
            return Ok(());
        };

        let mut combined_conflicts = blockers;
        let mut last_failure: Option<SolveFailure<'a>> = None;
        for candidate in choices {
            let name = candidate.name.as_str();
            state.selected.insert(name, candidate);
            match self.solve(state) {
                Ok(()) => return Ok(()),
                Err(mut err) => {
                    state.selected.remove(name);
                    // Conflict-directed backjumping: if the failure did not depend on
                    // `name` at all, no other version of `name` can resolve it.
                    if !err.conflict_set.contains(name) {
                        return Err(err);
                    }
                    err.conflict_set.remove(name);
                    combined_conflicts.extend(err.conflict_set.iter().copied());
                    last_failure = Some(err);
                }
            }
        }

        let mut failure = last_failure.unwrap_or(SolveFailure {
            requester,
            link,
            conflict_with: None,
            conflict_set: HashSet::new(),
        });
        failure.conflict_set = combined_conflicts;
        Err(failure)
    }

    fn production(&self, state: &State<'a>) -> HashSet<&'a str> {
        let mut production = HashSet::new();
        let mut pending: Vec<_> = self.root.requires.iter().collect();
        while let Some(link) = pending.pop() {
            if is_platform(&link.name) || self.root.provides(link) {
                continue;
            }
            let provider = state
                .selected
                .get(link.name.as_str())
                .copied()
                .filter(|candidate| candidate.provides(link))
                .or_else(|| {
                    state
                        .selected
                        .values()
                        .copied()
                        .find(|candidate| candidate.provides(link))
                });
            if let Some(candidate) = provider
                && production.insert(candidate.name.as_str())
            {
                pending.extend(&candidate.requires);
            }
        }
        production
    }
}

pub(super) fn stability_name(name: &str) -> Option<u8> {
    match name.to_ascii_lowercase().as_str() {
        "stable" => Some(0),
        "rc" => Some(5),
        "beta" => Some(10),
        "alpha" => Some(15),
        "dev" => Some(20),
        _ => None,
    }
}

pub(super) fn version_stability(version: &str) -> u8 {
    if version::is_dev(version) {
        20
    } else if version.contains("-alpha") {
        15
    } else if version.contains("-beta") {
        10
    } else if version.contains("-RC") {
        5
    } else {
        0
    }
}

pub(super) fn stability_flags(manifest: &Value, minimum: u8) -> Result<BTreeMap<String, u8>> {
    let mut flags = BTreeMap::new();
    for (name, value) in ["require", "require-dev"]
        .into_iter()
        .filter_map(|key| manifest[key].as_object())
        .flatten()
    {
        let text = value
            .as_str()
            .ok_or("root package constraint must be a string")?;
        insert_stability_flag(&mut flags, name, text, minimum);
    }
    Ok(flags)
}

fn insert_stability_flag(flags: &mut BTreeMap<String, u8>, name: &str, text: &str, minimum: u8) {
    let (source, _) = constraint::split_inline_alias(text);
    let (cleaned, _) = constraint::split_reference(source);
    let explicit = cleaned
        .split(['|', ',', ' '])
        .filter_map(|part| {
            part.rsplit_once('@')
                .and_then(|(_, stability)| stability_name(stability))
        })
        .max();
    let inferred = cleaned
        .split(['|', ',', ' '])
        .filter_map(|part| {
            version::normalize(part.trim_start_matches(['^', '~', '<', '>', '=']))
                .map(|version| version_stability(&version))
        })
        .filter(|stability| *stability > 0 && *stability >= minimum)
        .max();
    if let Some(stability) = explicit.or(inferred) {
        flags
            .entry(name.to_ascii_lowercase())
            .and_modify(|old: &mut u8| *old = (*old).max(stability))
            .or_insert(stability);
    }
}
