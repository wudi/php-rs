mod zip_extract;

use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

thread_local! {
    static ACTIVE_LOCKS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct VendorLock {
    _file: Option<File>,
    canonical: PathBuf,
}

impl Drop for VendorLock {
    fn drop(&mut self) {
        ACTIVE_LOCKS.with(|locks| {
            let mut locks = locks.borrow_mut();
            if let Some(pos) = locks.iter().rposition(|p| p == &self.canonical) {
                locks.remove(pos);
            }
        });
    }
}

pub(super) fn acquire_vendor_lock(parent: &Path) -> Result<VendorLock> {
    fs::create_dir_all(parent)?;
    let canonical = parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf());
    let already_owned = ACTIVE_LOCKS.with(|locks| locks.borrow().iter().any(|p| p == &canonical))
        || env::var_os("PHP_RS_COMPOSER_LOCKED_DIRS")
            .is_some_and(|list| env::split_paths(&list).any(|p| p == canonical));
    let file = if already_owned {
        None
    } else {
        let lock = File::open(parent)?;
        lock.lock()?;
        Some(lock)
    };
    ACTIVE_LOCKS.with(|locks| locks.borrow_mut().push(canonical.clone()));
    Ok(VendorLock {
        _file: file,
        canonical,
    })
}

pub(super) fn current_locked_dirs() -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = env::var_os("PHP_RS_COMPOSER_LOCKED_DIRS")
        .map(|list| env::split_paths(&list).collect())
        .unwrap_or_default();
    ACTIVE_LOCKS.with(|locks| {
        for p in locks.borrow().iter() {
            if !dirs.contains(p) {
                dirs.push(p.clone());
            }
        }
    });
    (!dirs.is_empty())
        .then(|| env::join_paths(dirs).ok())
        .flatten()
}

use super::{
    Result,
    advisory::Policy,
    audit,
    auth::Auth,
    autoload, binary,
    cache::{self, Cache, CachePaths},
    constraint::Constraint,
    download, git_source, lockfile, metadata, path_repository, platform_install, preference,
    progress, repository,
    scripts::Scripts,
    transaction, update, version,
};

#[derive(Default)]
pub(super) struct Options {
    pub(super) directory: PathBuf,
    pub(super) no_dev: bool,
    pub(super) no_cooldown: bool,
    no_blocking: bool,
    filter_locked: bool,
    pub(super) no_scripts: bool,
    pub(super) no_plugins: bool,
    pub(super) no_interaction: bool,
    pub(super) no_progress: bool,
    pub(super) no_ansi: bool,
    pub(super) quiet: bool,
    no_autoloader: bool,
    autoload: autoload::Options,
    pub(super) no_cache: bool,
    download_only: bool,
    pub(super) dry_run: bool,
    pub(super) validated_lock: bool,
    pub(super) manifest_path: Option<PathBuf>,
    pub(super) audit: audit::Installer,
    verbose: bool,
    pub(super) preference: Option<preference::Mode>,
    pub(super) root_version: Option<String>,
    pub(super) reinstall: Option<super::reinstall::Selection>,
    pub(super) platform_filter: platform_install::Filter,
}

pub(super) struct Package {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) normalized: String,
    pub(super) install_path: PathBuf,
    pub(super) custom_install_path: Option<PathBuf>,
    pub(super) url: String,
    pub(super) checksum: String,
    pub(super) git: Option<git_source::Source>,
    pub(super) dev: bool,
    pub(super) metadata: Map<String, Value>,
}

impl Package {
    pub(super) fn physical_path(&self, root: &Path, vendor: &Path) -> PathBuf {
        if let Some(custom) = &self.custom_install_path {
            if custom.is_absolute() {
                custom.clone()
            } else {
                root.join(custom)
            }
        } else {
            vendor.join(&self.install_path)
        }
    }

    pub(super) fn inventory_install_path(&self, root: &Path, vendor_dir: &Path) -> Option<String> {
        if self.is_metapackage() {
            return None;
        }
        if let Some(custom) = &self.custom_install_path {
            let abs = if custom.is_absolute() {
                custom.clone()
            } else {
                root.join(custom)
            };
            let rel = super::relative_path(&root.join(vendor_dir).join("composer"), &abs);
            return Some(if rel.starts_with("..") {
                rel.to_string_lossy().into_owned()
            } else {
                format!("./{}", rel.display())
            });
        }
        Some(metadata::install_path(&self.install_path))
    }

    pub(super) fn base_path(&self) -> &Path {
        let Some(target) = self.metadata.get("target-dir").and_then(Value::as_str) else {
            return &self.install_path;
        };
        let parts = Path::new(target)
            .components()
            .rev()
            .filter(|part| matches!(part, Component::Normal(_)));
        let mut install = self.install_path.components();
        for suffix in parts {
            if install.next_back() != Some(suffix) {
                return &self.install_path;
            }
        }
        install.as_path()
    }

    pub(super) fn is_metapackage(&self) -> bool {
        self.metadata.get("type").and_then(Value::as_str) == Some("metapackage")
    }

    pub(super) fn is_path_dist(&self) -> bool {
        self.metadata.get("dist").is_some_and(path_dist)
    }

    pub(super) fn dist_type(&self) -> &str {
        self.metadata
            .get("dist")
            .and_then(|dist| dist["type"].as_str())
            .unwrap_or("zip")
    }

    pub(super) fn installation_source(&self) -> Option<&'static str> {
        if self.is_metapackage() {
            None
        } else if self.git.is_some() {
            Some("source")
        } else {
            Some("dist")
        }
    }
}

pub(super) fn help() {
    println!(
        "Usage: php-rs composer install [--working-dir DIR] [--no-dev] [--no-autoloader] [--no-progress] [--dry-run] [--audit] [--audit-format FORMAT]"
    );
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let Some(options) = parse_options(args)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let root = options.directory.canonicalize()?;
    let no_blocking = options.no_blocking;
    run_in_project(&root, options, no_blocking)
}

pub(super) fn run_in_project(
    root: &Path,
    mut options: Options,
    no_blocking: bool,
) -> Result<ExitCode> {
    let _progress_scope = progress::enter(options.progress_settings());
    let manifest_path = options.project_manifest(root);
    let source = fs::read(&manifest_path)?;
    let mut manifest = json_from_bytes(&manifest_path, &source)?;
    if manifest["version"].is_null()
        && let Some(version) = &options.root_version
    {
        manifest["version"] = Value::String(version.clone());
    }
    options.enable_config(&manifest)?;
    let lock_path = lockfile::path_for_manifest(&manifest_path);
    if manifest["config"]["lock"].as_bool() == Some(false) || !lock_path.try_exists()? {
        let reason = if manifest["config"]["lock"].as_bool() == Some(false) {
            "Lockfile creation is disabled in config."
        } else {
            "No composer.lock file present."
        };
        eprintln!(
            "{reason} Updating dependencies to latest instead of installing from lock file. See https://getcomposer.org/install for more information."
        );
        return update::resolve_and_install(root, &source, &manifest, options, no_blocking);
    }
    options.no_blocking |= no_blocking;
    options.filter_locked = true;
    let lock = read_json(&lock_path)?;
    let mut scripts = scripts(root, &manifest, &options)?;
    scripts.activate_installed_plugins_interactive(
        &source,
        options.no_plugins,
        super::plugin::is_interactive(options.no_interaction),
    )?;
    let status = scripts.dispatch("pre-install-cmd")?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    install_locked(
        root,
        &source,
        &manifest,
        &lock,
        options,
        &mut scripts,
        "post-install-cmd",
        None,
    )
}

impl Options {
    pub(super) fn progress_settings(&self) -> progress::Settings {
        progress::Settings {
            no_progress: self.no_progress,
            no_ansi: self.no_ansi,
            quiet: self.quiet,
            verbose: self.verbose,
        }
    }

    pub(super) fn project_manifest(&self, root: &Path) -> PathBuf {
        self.manifest_path
            .clone()
            .unwrap_or_else(|| super::manifest_path(root))
    }

    pub(super) fn enable_config(&mut self, manifest: &Value) -> Result<()> {
        self.autoload.enable_config(manifest);
        if self.autoload.strict_psr && !self.autoload.optimize {
            return Err("--strict-psr-autoloader mode only works with optimized autoloader, use --optimize-autoloader or --classmap-authoritative if you want a strict return value.".into());
        }
        Ok(())
    }

    fn audit_installed<T: std::borrow::Borrow<Value>>(
        &self,
        root: &Path,
        source: &[u8],
        manifest: &Value,
        packages: impl IntoIterator<Item = T>,
    ) -> Result<ExitCode> {
        self.audit.run(
            root,
            source,
            manifest,
            packages,
            "installed",
            self.no_cache,
            self.verbose,
        )
    }

    pub(super) fn audit_locked(
        &self,
        root: &Path,
        source: &[u8],
        manifest: &Value,
        lock: &Value,
        scripts: &mut Scripts<'_>,
    ) -> Result<ExitCode> {
        report_abandoned(lock, self);
        let status = scripts.dispatch("post-update-cmd")?;
        if status != ExitCode::SUCCESS {
            return Ok(status);
        }
        self.audit.run(
            root,
            source,
            manifest,
            audit::locked_entries(lock),
            "locked",
            self.no_cache,
            self.verbose,
        )
    }
}

pub(super) fn scripts<'a>(
    root: &'a Path,
    manifest: &'a Value,
    options: &Options,
) -> Result<Scripts<'a>> {
    let vendor = vendor_directory(manifest)?;
    let bin = binary::directory(manifest, root, &vendor)?;
    let mut scripts = Scripts::new(
        manifest,
        root,
        root.join(vendor).join(bin),
        !options.no_scripts && !options.dry_run,
        !options.no_dev,
    );
    if !options.dry_run {
        scripts.enable_plugin_events();
    }
    if let Some(version) = &options.root_version {
        scripts.set_root_version(version);
    }
    if let Some(path) = &options.manifest_path {
        scripts.set_manifest_path(path);
    }
    Ok(scripts)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep install inputs and execution options explicit at this boundary"
)]
pub(super) fn install_locked(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    lock: &Value,
    mut options: Options,
    scripts: &mut Scripts<'_>,
    post_event: &str,
    committed: Option<&Cell<bool>>,
) -> Result<ExitCode> {
    let _progress_scope = progress::enter(options.progress_settings());
    let project_manifest = options.project_manifest(root);
    options.autoload.manifest_path = Some(project_manifest.clone());
    let resolved_root =
        super::root_package::enrich(root, manifest, options.root_version.as_deref());
    let manifest = resolved_root.as_ref();
    if manifest["config"]["lock"] != false {
        options.autoload.lock_hash = lock["content-hash"].as_str().map(str::to_owned);
    }
    let vendor_dir = vendor_directory(manifest)?;
    let bin_dir = binary::directory(manifest, root, &vendor_dir)?;
    let full_bins = binary::full_compatibility(manifest)?;
    let vendor = root.join(&vendor_dir);
    let parent = vendor.parent().expect("vendor has a parent");
    let development = if options.no_dev {
        ""
    } else {
        " (including require-dev)"
    };
    if options.reinstall.is_none() {
        eprintln!("Installing dependencies from lock file{development}");
    }
    if !options.validated_lock {
        eprintln!("Verifying lock file contents can be installed on current platform.");
    }
    if !options.validated_lock && !lockfile::is_fresh(source, lock)? {
        eprintln!(
            "Warning: The lock file is not up to date with the latest changes in composer.json. You may be getting outdated dependencies. It is recommended that you run `composer update` or `composer update <package name>`."
        );
    }
    let index = (!options.validated_lock).then(|| lockfile::index(manifest, lock, !options.no_dev));
    if let Some(index) = &index
        && !index.missing.is_empty()
    {
        for diagnostic in &index.missing {
            eprintln!("{diagnostic}");
        }
        for guidance in lockfile::MISSING_REQUIREMENT_GUIDANCE {
            eprintln!("{guidance}");
        }
        if manifest
            .pointer("/config/allow-missing-requirements")
            .and_then(Value::as_bool)
            != Some(true)
        {
            return Ok(ExitCode::from(4));
        }
    }
    let preference = preference::Preferences::new(root, source, manifest, options.preference)?;
    let mut packages = locked_packages(lock, &options, &preference)?;
    if let Some(index) = index
        && (!lockfile::validate_graph(index, manifest, lock, !options.no_dev)
            || !platform_install::validate(
                manifest,
                lock,
                &packages,
                !options.no_dev,
                &options.platform_filter,
            ))
    {
        return Ok(ExitCode::from(2));
    }
    if options.filter_locked
        && !packages.is_empty()
        && blocked_locked_packages(root, source, manifest, lock, &packages, &options)?
    {
        return Ok(ExitCode::from(2));
    }
    let install_lock = if options.dry_run {
        None
    } else {
        Some(acquire_vendor_lock(parent)?)
    };
    if fs::symlink_metadata(&vendor).is_ok_and(|info| !info.is_dir()) {
        return Err("vendor directory must be a real directory".into());
    }
    if fs::symlink_metadata(vendor.join("composer")).is_ok_and(|info| !info.is_dir()) {
        return Err("vendor/composer must be a real directory".into());
    }
    let installed_path = vendor.join("composer/installed.json");
    let mut previous = if installed_path.try_exists()? {
        Some(read_json(&installed_path)?)
    } else {
        None
    };
    if let Some(selection) = &options.reinstall
        && previous.as_ref() != Some(&selection.original)
    {
        return Err("Installed packages changed while preparing reinstall".into());
    }
    let interactive = super::plugin::is_interactive(options.no_interaction);
    let incoming_plugins = if options.no_plugins
        || options.dry_run
        || options.download_only
        || !packages
            .iter()
            .any(|package| super::plugin::is_plugin(&package.metadata))
    {
        Vec::new()
    } else {
        super::plugin::allowed_with_interaction(
            root,
            source,
            Some(lock),
            transaction::operation_order(&packages)
                .into_iter()
                .map(|index| {
                    let package = &packages[index];
                    (package.name.as_str(), &package.metadata)
                }),
            interactive,
        )?
    };
    // If an incoming plugin modifies downloads or install paths and is not yet active
    // (or is being updated to a new version), install and activate it (plus its
    // dependencies) in an earlier wave so its pre/post-file-download and custom
    // installer hooks run for all remaining packages.
    let is_depended_on = |plugin_name: &str| -> bool {
        let mut names = vec![plugin_name.to_ascii_lowercase()];
        if let Some(pkg) = packages.iter().find(|p| p.name == plugin_name)
            && let Some(replaces) = pkg.metadata.get("replace").and_then(Value::as_object)
        {
            for k in replaces.keys() {
                names.push(k.to_ascii_lowercase());
            }
        }
        packages.iter().any(|other| {
            other.name != plugin_name
                && other
                    .metadata
                    .get("require")
                    .and_then(Value::as_object)
                    .is_some_and(|req| {
                        req.keys()
                            .any(|k| names.iter().any(|n| n.eq_ignore_ascii_case(k)))
                    })
        })
    };
    let early_plugins: HashSet<String> = incoming_plugins
        .iter()
        .filter(|plugin| {
            if !(plugin.modifies_downloads
                || plugin.modifies_install_path
                || is_depended_on(&plugin.name))
            {
                return false;
            }
            if !scripts.active_plugin_names().contains(&plugin.name) {
                return true;
            }
            let locked_version = packages
                .iter()
                .find(|p| p.name == plugin.name)
                .map(|p| p.version.as_str());
            let prev_version = previous
                .as_ref()
                .and_then(|v| v["packages"].as_array())
                .and_then(|arr| {
                    arr.iter().find(|e| {
                        e["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(&plugin.name))
                    })
                })
                .and_then(|e| e["version"].as_str());
            locked_version != prev_version
        })
        .map(|plugin| plugin.name.clone())
        .collect();
    if !early_plugins.is_empty()
        && !options.dry_run
        && !options.download_only
        && options.reinstall.is_none()
    {
        let wave_names = collect_wave_dependencies(&packages, &early_plugins);
        let wave_packages: Vec<_> = packages
            .iter()
            .filter(|package| wave_names.contains(&package.name))
            .collect();
        let wave_plugins: Vec<_> = incoming_plugins
            .iter()
            .filter(|plugin| wave_names.contains(&plugin.name))
            .cloned()
            .collect();
        if !wave_packages.is_empty() {
            install_early_wave(
                root,
                &vendor_dir,
                &vendor,
                &bin_dir,
                full_bins,
                manifest,
                lock,
                &packages,
                &wave_packages,
                &wave_plugins,
                previous.as_ref(),
                &options,
                scripts,
            )?;
            previous = if installed_path.try_exists()? {
                Some(read_json(&installed_path)?)
            } else {
                None
            };
        }
    }
    resolve_custom_install_paths(root, &vendor_dir, &mut packages, scripts)?;
    if let Some(entries) = previous
        .as_ref()
        .and_then(|value| value["packages"].as_array())
    {
        for entry in entries {
            let Some(name) = entry["name"].as_str() else {
                continue;
            };
            let Ok(index) = packages.binary_search_by(|package| package.name.as_str().cmp(name))
            else {
                continue;
            };
            let package = &mut packages[index];
            if package.is_metapackage()
                || options
                    .reinstall
                    .as_ref()
                    .is_some_and(|selection| selection.names.contains(&package.name))
                || (options.reinstall.is_none() && !package.physical_path(root, &vendor).is_dir())
            {
                continue;
            }
            match entry["installation-source"].as_str() {
                Some("source") => {
                    if !package.is_path_dist()
                        && let Some(source) = package
                            .metadata
                            .get("source")
                            .and_then(git_source::Source::from_lock)
                    {
                        package.git = Some(source);
                    }
                }
                Some("dist")
                    if package.metadata.get("dist").is_some_and(archive_dist)
                        && (!version::is_dev(&package.normalized)
                            || entry["version_normalized"]
                                .as_str()
                                .is_some_and(version::is_dev)) =>
                {
                    package.git = None;
                }
                _ => {}
            }
        }
    }
    let has_custom_installers = scripts.has_custom_installers()?;
    let package_scripts = scripts.has_package_scripts();
    let track_package_events = !options.dry_run
        && !options.download_only
        && (package_scripts
            || has_custom_installers
            || (!options.no_plugins
                && (!incoming_plugins.is_empty() || scripts.has_package_listeners()?)));
    let plan = transaction::Plan::build(
        root,
        &vendor_dir,
        &vendor,
        previous.as_ref(),
        &packages,
        options.dry_run,
        track_package_events,
        options.reinstall.as_ref().map(|selection| &selection.names),
    )?;
    if options.reinstall.is_some() {
        plan.report_reinstall();
    } else {
        plan.report();
    }
    if options.dry_run {
        plan.report_operations(&packages, options.verbose);
        report_abandoned(lock, &options);
        return options.audit_installed(
            root,
            source,
            manifest,
            previous.iter().flat_map(audit::installed_entries),
        );
    }
    for package in &plan.downloads {
        super::plugin::validate_download(package)?;
    }
    if !options.download_only
        && options.reinstall.is_none()
        && plan.downloads.is_empty()
        && previous.as_ref().is_some_and(|previous| {
            metadata::inventory_matches(root, &vendor_dir, previous, &packages, !options.no_dev)
        })
    {
        report_abandoned(lock, &options);
        let violations = if !options.no_autoloader && !scripts.has_listener("pre-autoload-dump")? {
            let spinner = start_autoload_progress(&options);
            let violations = autoload::write(
                root,
                &vendor,
                &vendor_dir,
                manifest,
                &packages,
                !options.no_dev,
                &options.platform_filter,
                &options.autoload,
            )?
            .psr_violations;
            finish_autoload_progress(spinner, &options);
            Some(violations)
        } else {
            None
        };
        // The package inventory does not include root metadata or lock aliases.
        metadata::write_versions(
            root,
            &vendor.join("composer"),
            &vendor_dir,
            manifest,
            lock,
            &packages,
            !options.no_dev,
        )?;
        if let Some(committed) = committed {
            committed.set(true);
        }
        drop(install_lock);
        return finish_install(
            root,
            source,
            &vendor,
            &vendor_dir,
            manifest,
            &packages,
            &options,
            scripts,
            violations,
            post_event,
        );
    }

    let (local, remote): (Vec<_>, Vec<_>) = plan
        .downloads
        .iter()
        .copied()
        .partition(|package| package.is_path_dist());
    let auth = if remote.is_empty() {
        Auth::default()
    } else {
        Auth::load(root, manifest)?
    };
    let secure_http = manifest
        .pointer("/config/secure-http")
        .and_then(Value::as_bool)
        != Some(false);
    let cache = (!options.no_cache)
        .then(|| Cache::from_config(root, manifest))
        .flatten();
    if let Some(cache) = &cache {
        cache.maybe_gc(manifest);
    }
    let git_cache = (!options.no_cache)
        .then(|| CachePaths::from_config(root, manifest).vcs)
        .flatten()
        .map(|path| git_source::Cache {
            path,
            read_only: cache::read_only(manifest),
        });
    if options.download_only {
        for package in &local {
            path_repository::install(root, &vendor, None, package)?;
        }
        if !remote.is_empty() {
            let work = tempfile::tempdir_in(parent)?;
            download::install_with_hooks(
                &remote,
                work.path(),
                root,
                None,
                secure_http,
                &auth,
                cache.as_ref(),
                git_cache.as_ref(),
                Some(scripts),
            )?;
        }
        drop(install_lock);
        report_abandoned(lock, &options);
        let status = scripts.dispatch(post_event)?;
        if status != ExitCode::SUCCESS {
            return Ok(status);
        }
        return options.audit_installed(
            root,
            source,
            manifest,
            previous.iter().flat_map(audit::installed_entries),
        );
    }
    let work = tempfile::tempdir_in(parent)?;
    // A sibling staging path keeps relative path-package symlinks valid before
    // and after the vendor directory is published.
    let sibling = packages
        .iter()
        .any(Package::is_path_dist)
        .then(|| tempfile::tempdir_in(parent))
        .transpose()?;
    let staging = if let Some(sibling) = &sibling {
        fs::remove_dir(sibling.path())?;
        sibling.path().to_owned()
    } else {
        work.path().join("vendor")
    };
    let reinstall_paths = if options.reinstall.is_some() {
        fs::create_dir(&staging)?;
        let packages: Vec<_> = plan
            .downloads
            .iter()
            .filter(|package| package.custom_install_path.is_none())
            .map(|package| package.base_path().to_owned())
            .collect();
        Some((packages, plan.reinstall_proxies(&bin_dir)))
    } else {
        plan.prepare(root, &vendor, &staging, &bin_dir)?;
        None
    };
    for package in local {
        path_repository::install(root, &vendor, Some(&staging), package)?;
    }
    let dist_fallbacks = download::install_with_hooks(
        &remote,
        work.path(),
        root,
        Some(&staging),
        secure_http,
        &auth,
        cache.as_ref(),
        git_cache.as_ref(),
        Some(scripts),
    )?;
    let changed_plugins: BTreeSet<_> = plan
        .downloads
        .iter()
        .filter(|package| super::plugin::is_plugin(&package.metadata))
        .map(|package| package.name.clone())
        .collect();
    let reinstall = options.reinstall.is_some();
    let package_events = if track_package_events
        && (package_scripts || scripts.has_package_listeners()? || !changed_plugins.is_empty())
    {
        let operations = plan.package_operations(&packages, lock, reinstall);
        (!operations.is_empty())
            .then(|| super::package_events::Transaction::new(operations, reinstall))
    } else {
        None
    };
    let custom_ops = if has_custom_installers {
        plan.custom_installer_ops(&packages)
    } else {
        Vec::new()
    };
    for name in dist_fallbacks {
        let index = packages
            .binary_search_by(|package| package.name.cmp(&name))
            .expect("fallback package is in the installation plan");
        packages[index].git = None;
    }
    let bins = packages.iter().filter(|package| {
        options
            .reinstall
            .as_ref()
            .is_none_or(|selection| selection.names.contains(&package.name))
    });
    binary::install(
        root,
        &vendor_dir,
        &staging,
        &bin_dir,
        bins,
        previous.is_none(),
        full_bins,
    )?;
    let lock_path = lockfile::path_for_manifest(&project_manifest);
    let layout = if options.reinstall.is_some() {
        Some(installed_path.as_path())
    } else {
        (manifest["config"]["lock"] != false).then_some(lock_path.as_path())
    };
    metadata::write_inventory(
        root,
        &staging.join("composer"),
        &vendor_dir,
        manifest,
        lock,
        &packages,
        !options.no_dev,
        layout,
    )?;
    if let Some(events) = &package_events {
        events.prepare(scripts, previous.as_ref())?;
    } else if !options.no_plugins {
        scripts.retire_plugins(
            &packages,
            &changed_plugins,
            &incoming_plugins,
            options.reinstall.is_some(),
        )?;
    }
    // Newly activated plugins may register a pre-autoload listener.
    let generate_autoload = !options.no_autoloader
        && package_events.is_none()
        && !scripts.will_activate_plugins(&incoming_plugins)
        && !scripts.has_listener("pre-autoload-dump")?;
    report_abandoned(lock, &options);
    let write_autoload = |location| -> Result<bool> {
        let spinner = start_autoload_progress(&options);
        let violations = autoload::write_to(
            root,
            location,
            &staging,
            &vendor_dir,
            manifest,
            &packages,
            !options.no_dev,
            &options.platform_filter,
            &options.autoload,
        )?
        .psr_violations;
        finish_autoload_progress(spinner, &options);
        Ok(violations)
    };
    let mut finish_package_operations = || {
        for (op, data) in &custom_ops {
            scripts.custom_install_op(op, data)?;
        }
        if let Some(events) = &package_events {
            events.complete(scripts, &vendor, &incoming_plugins)?;
        }
        scripts.activate_plugins(&vendor, &incoming_plugins)
    };
    let violations = if let Some((changed, proxies)) = reinstall_paths {
        transaction::publish_reinstall(&vendor, &staging, |transaction| {
            for path in changed {
                transaction.replace(&path, true)?;
            }
            let violations = generate_autoload
                .then(|| write_autoload(&vendor))
                .transpose()?;
            for path in &proxies {
                transaction.replace_proxy(path)?;
            }
            for file in ["installed.json", "installed.php", "InstalledVersions.php"] {
                transaction.replace_metadata(&Path::new("composer").join(file))?;
            }
            if generate_autoload {
                for file in autoload::OUTPUT_FILES {
                    transaction.replace(Path::new(file), false)?;
                }
            }
            finish_package_operations()?;
            Ok(violations)
        })?
    } else {
        let violations = generate_autoload
            .then(|| write_autoload(&staging))
            .transpose()?;
        if incoming_plugins.is_empty() && package_events.is_none() && custom_ops.is_empty() {
            transaction::publish(&staging, &vendor)?;
        } else {
            transaction::publish_with(&staging, &vendor, finish_package_operations)?;
        }
        violations
    };
    if let Some(committed) = committed {
        committed.set(true);
    }
    drop(install_lock);
    finish_install(
        root,
        source,
        &vendor,
        &vendor_dir,
        manifest,
        &packages,
        &options,
        scripts,
        violations,
        post_event,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep install inputs and execution options explicit at this boundary"
)]
fn finish_install(
    root: &Path,
    source: &[u8],
    vendor: &Path,
    vendor_dir: &Path,
    manifest: &Value,
    packages: &[Package],
    options: &Options,
    scripts: &mut Scripts<'_>,
    violations: Option<bool>,
    post_event: &str,
) -> Result<ExitCode> {
    if !options.no_autoloader {
        let violations = if let Some(violations) = violations {
            violations
        } else {
            if !progress::is_active() {
                report_autoload(options);
            }
            let status =
                scripts.dispatch_autoload("pre-autoload-dump", options.autoload.optimize)?;
            if status != ExitCode::SUCCESS {
                return Ok(status);
            }
            let spinner = (options.reinstall.is_none() && progress::is_active())
                .then(|| progress::Spinner::start(autoload_label(options, false)));
            let violations = autoload::write(
                root,
                vendor,
                vendor_dir,
                manifest,
                packages,
                !options.no_dev,
                &options.platform_filter,
                &options.autoload,
            )?
            .psr_violations;
            finish_autoload_progress(spinner, options);
            violations
        };
        let status = scripts.dispatch_autoload("post-autoload-dump", options.autoload.optimize)?;
        if status != ExitCode::SUCCESS {
            return Ok(status);
        }
        if options.autoload.strict_psr && violations {
            return Ok(ExitCode::from(6));
        }
    }
    if options.reinstall.is_none() {
        report_funding(packages);
    }
    let status = scripts.dispatch(post_event)?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    options.audit_installed(
        root,
        source,
        manifest,
        packages
            .iter()
            .map(|package| Value::Object(package.metadata.clone())),
    )
}

fn autoload_label(options: &Options, past_tense: bool) -> &'static str {
    match (options.autoload.optimize, past_tense) {
        (true, false) => "Generating optimized autoload files",
        (false, false) => "Generating autoload files",
        (true, true) => "Generated optimized autoload files",
        (false, true) => "Generated autoload files",
    }
}

fn start_autoload_progress(options: &Options) -> Option<progress::Spinner> {
    if options.reinstall.is_some() {
        return None;
    }
    if progress::is_active() {
        Some(progress::Spinner::start(autoload_label(options, false)))
    } else {
        report_autoload(options);
        None
    }
}

fn finish_autoload_progress(spinner: Option<progress::Spinner>, options: &Options) {
    if let Some(spinner) = spinner {
        spinner.finish_with(autoload_label(options, true));
    }
}

fn report_autoload(options: &Options) {
    if options.reinstall.is_none() {
        eprintln!("{}", autoload_label(options, false));
    }
}

fn report_abandoned(lock: &Value, options: &Options) {
    if options.reinstall.is_some() {
        return;
    }
    for package in ["packages", "packages-dev"]
        .into_iter()
        .flat_map(|section| lock[section].as_array().into_iter().flatten())
    {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        let replacement = match &package["abandoned"] {
            Value::Bool(true) => "No replacement was suggested".into(),
            Value::String(replacement) => format!("Use {replacement} instead"),
            _ => continue,
        };
        eprintln!("Package {name} is abandoned, you should avoid using it. {replacement}.");
    }
}

fn report_funding(packages: &[Package]) {
    if env::var("COMPOSER_FUND")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .is_some_and(|value| value.trunc() == 0.0)
    {
        return;
    }
    let funded = packages
        .iter()
        .filter(|package| {
            package
                .metadata
                .get("funding")
                .is_some_and(|funding| funding.as_array().is_some_and(|links| !links.is_empty()))
        })
        .count();
    match funded {
        0 => return,
        1 => eprintln!("1 package you are using is looking for funding."),
        count => eprintln!("{count} packages you are using are looking for funding."),
    }
    eprintln!("Use the `composer fund` command to find out more!");
}

pub(super) fn parse_options(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>> {
    let mut options = Options {
        directory: PathBuf::from("."),
        ..Options::default()
    };
    let mut prefer_source = false;
    let mut prefer_dist = false;
    let mut prefer_install = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                help();
                return Ok(None);
            }
            Some("--no-cooldown") => options.no_cooldown = true,
            Some("--no-blocking" | "--no-security-blocking") => options.no_blocking = true,
            Some("--no-dev") => options.no_dev = true,
            Some("--dev") => options.no_dev = false,
            Some("--no-scripts") => options.no_scripts = true,
            Some("--no-plugins") => options.no_plugins = true,
            Some("--no-install") => {
                return Err("Invalid option \"--no-install\". Use \"composer update --no-install\" instead if you are trying to update the composer.lock file.".into());
            }
            Some("--optimize-autoloader" | "-o") => options.autoload.optimize = true,
            Some("--apcu-autoloader") => options.autoload.apcu = true,
            Some("--apcu-autoloader-prefix") => {
                let prefix = args
                    .next()
                    .ok_or("missing --apcu-autoloader-prefix value")?;
                options.autoload.apcu_prefix =
                    Some(prefix.into_string().map_err(|_| "invalid APCu prefix")?);
            }
            Some(arg) if arg.starts_with("--apcu-autoloader-prefix=") => {
                options.autoload.apcu_prefix =
                    Some(arg["--apcu-autoloader-prefix=".len()..].into());
            }
            Some("--classmap-authoritative" | "-a") => options.autoload.authoritative = true,
            Some("--strict-psr-autoloader") => options.autoload.strict_psr = true,
            Some("--no-autoloader") => options.no_autoloader = true,
            Some("--no-cache") => options.no_cache = true,
            Some("--audit") => {
                options.audit.enabled = true;
                options.audit.fail_on_findings = true;
            }
            Some("--audit-format") => {
                let value = args.next().ok_or("missing audit format")?;
                options.audit.format =
                    audit::Format::parse_installer(value.to_str().ok_or("invalid audit format")?)?;
            }
            Some(value) if value.starts_with("--audit-format=") => {
                options.audit.format =
                    audit::Format::parse_installer(&value["--audit-format=".len()..])?;
            }
            Some("-v" | "-vv" | "-vvv" | "--verbose") => options.verbose = true,
            Some("--dry-run") => options.dry_run = true,
            Some("--download-only") => options.download_only = true,
            Some("--ignore-platform-reqs") => options.platform_filter.all = true,
            Some("--ignore-platform-req") => {
                let name = args.next().ok_or("missing platform requirement")?;
                options
                    .platform_filter
                    .add(name.to_str().ok_or("invalid platform requirement")?)?;
            }
            Some(arg) if arg.starts_with("--ignore-platform-req=") => {
                options
                    .platform_filter
                    .add(&arg["--ignore-platform-req=".len()..])?;
            }
            Some("--prefer-source") => prefer_source = true,
            Some("--prefer-dist") => prefer_dist = true,
            Some("--prefer-install") => {
                let value = args.next().ok_or("missing --prefer-install value")?;
                prefer_install = Some(preference::Mode::parse(value.to_str().unwrap_or_default())?);
            }
            Some(arg) if arg.starts_with("--prefer-install=") => {
                prefer_install = Some(preference::Mode::parse(&arg["--prefer-install=".len()..])?);
            }
            Some("--no-interaction" | "-n") => options.no_interaction = true,
            Some("--no-progress") => options.no_progress = true,
            Some("--no-ansi") => options.no_ansi = true,
            Some("--ansi") => options.no_ansi = false,
            Some("--quiet" | "-q") => options.quiet = true,
            Some("--working-dir" | "-d") => {
                options.directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(arg) if arg.starts_with("--working-dir=") => {
                options.directory = arg["--working-dir=".len()..].into();
            }
            _ => {
                return Err(
                    format!("unsupported install option: {}", arg.to_string_lossy()).into(),
                );
            }
        }
    }
    options.preference = if prefer_source || prefer_dist {
        if prefer_install.is_some() {
            let flag = if prefer_source {
                "--prefer-source"
            } else {
                "--prefer-dist"
            };
            return Err(format!("{flag} can not be used together with --prefer-install").into());
        }
        Some(if prefer_source {
            preference::Mode::Source
        } else {
            preference::Mode::Dist
        })
    } else {
        prefer_install
    };
    options.no_dev |=
        env::var_os("COMPOSER_NO_DEV").is_some_and(|value| !value.is_empty() && value != "0");
    Ok(Some(options))
}

pub(super) fn configured_vendor_directory(manifest: &Value) -> PathBuf {
    env::var_os("COMPOSER_VENDOR_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            manifest
                .pointer("/config/vendor-dir")
                .and_then(Value::as_str)
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from("vendor"))
}

pub(super) fn vendor_directory(manifest: &Value) -> Result<PathBuf> {
    let vendor_dir = configured_vendor_directory(manifest);
    if vendor_dir.as_os_str().is_empty()
        || !vendor_dir
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("native installation requires a relative vendor directory".into());
    }
    Ok(vendor_dir)
}

pub(super) fn read_json(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    json_from_bytes(path, &bytes)
}

pub(super) fn json_from_bytes(path: &Path, bytes: &[u8]) -> Result<Value> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    if !value.is_object() {
        return Err(format!("{}: expected a JSON object", path.display()).into());
    }
    Ok(value)
}

pub(super) fn valid_package_name(name: &str) -> bool {
    name.split_once('/').is_some_and(|(vendor, package)| {
        [vendor, package].into_iter().all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
    })
}

pub(super) fn archive_dist(entry: &Value) -> bool {
    matches!(
        entry["type"].as_str(),
        Some("zip" | "tar" | "gzip" | "xz" | "phar" | "file" | "rar")
    ) && entry["url"].as_str().is_some_and(|url| {
        ["https://", "http://", "file://"]
            .iter()
            .any(|scheme| url.starts_with(scheme))
    })
}

fn path_dist(dist: &Value) -> bool {
    dist["type"].as_str() == Some("path") && dist["url"].as_str().is_some_and(|url| !url.is_empty())
}

fn blocked_locked_packages(
    root: &Path,
    source: &[u8],
    manifest: &Value,
    lock: &Value,
    packages: &[Package],
    options: &Options,
) -> Result<bool> {
    let policy = Policy::new(manifest, options.no_blocking);
    if !policy.has_install_filters() {
        return Ok(false);
    }
    let mut versions: std::collections::BTreeMap<&str, Vec<Constraint>> = packages
        .iter()
        .map(|package| {
            (
                package.name.as_str(),
                vec![Constraint::exact(package.normalized.clone())],
            )
        })
        .collect();
    for alias in lock["aliases"].as_array().into_iter().flatten() {
        if let (Some(name), Some(original), Some(normalized)) = (
            alias["package"].as_str(),
            alias["version"].as_str(),
            alias["alias_normalized"].as_str(),
        ) && let Some(versions) = versions.get_mut(name)
            && versions
                .iter()
                .any(|version| version.intersects(&Constraint::exact(original.to_owned())))
        {
            versions.push(Constraint::exact(normalized.to_owned()));
        }
    }
    let filters =
        repository::locked_filters(root, source, manifest, &versions, options.no_cache, &policy)?;
    let mut blocked = false;
    for package in packages {
        let ids = filters.install_findings(&package.name, &versions[package.name.as_str()]);
        if !ids.is_empty() {
            if !blocked {
                eprintln!(
                    "Your lock file does not contain a compatible set of packages. Please run composer update."
                );
                blocked = true;
            }
            eprintln!(
                "  {} {} is blocked by dependency policy filters: {}.",
                package.name,
                package.version,
                ids.into_iter()
                    .map(|(list, id)| format!("{list} ({id})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    Ok(blocked)
}

pub(super) fn package_install_path(name: &str, target: &Value) -> Result<PathBuf> {
    let mut path = PathBuf::from(name);
    if target.is_null() {
        return Ok(path);
    }
    let target = target
        .as_str()
        .ok_or_else(|| format!("{name}: target-dir must be a string"))?;
    let target_path = Path::new(target.trim_start_matches('/'));
    for component in target_path.components() {
        match component {
            Component::Normal(part)
                if !part.as_encoded_bytes().contains(&0)
                    && !part.as_encoded_bytes().contains(&b'\\') =>
            {
                path.push(part)
            }
            Component::CurDir => {}
            _ => return Err(format!("{name}: invalid target-dir {target:?}").into()),
        }
    }
    Ok(path)
}

pub(super) fn locked_packages(
    lock: &Value,
    options: &Options,
    preference: &preference::Preferences,
) -> Result<Vec<Package>> {
    let mut packages = Vec::new();
    for (key, dev) in [("packages", false), ("packages-dev", true)] {
        if dev && options.no_dev {
            continue;
        }
        let entries = lock[key]
            .as_array()
            .ok_or_else(|| format!("invalid lock field {key}"))?;
        for entry in entries {
            let name = entry["name"].as_str().ok_or("locked package has no name")?;
            let version = entry["version"]
                .as_str()
                .ok_or("locked package has no version")?;
            if !valid_package_name(name) {
                return Err(format!("invalid locked package name: {name}").into());
            }
            let kind = entry["type"].as_str().unwrap_or("library");
            let url = entry
                .pointer("/dist/url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let normalized = entry["version_normalized"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| version::normalize(version))
                .ok_or_else(|| format!("{name}: invalid locked version {version}"))?;
            let archive = archive_dist(&entry["dist"]);
            let path = path_dist(&entry["dist"]);
            let git = if !path
                && kind != "metapackage"
                && (!archive || preference.prefers_source(name, version::is_dev(&normalized)))
            {
                git_source::Source::from_lock(&entry["source"])
            } else {
                None
            };
            if !options.dry_run && kind != "metapackage" && !archive && !path && git.is_none() {
                return Err(format!(
                    "{name}: native installation requires a supported archive/file/path distribution, or a locked Git commit"
                )
                .into());
            }
            packages.push(Package {
                name: name.to_ascii_lowercase(),
                version: version.into(),
                normalized,
                install_path: package_install_path(
                    &name.to_ascii_lowercase(),
                    &entry["target-dir"],
                )?,
                custom_install_path: None,
                url: url.into(),
                git,
                checksum: entry
                    .pointer("/dist/shasum")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .into(),
                dev,
                metadata: entry
                    .as_object()
                    .expect("named package is an object")
                    .clone(),
            });
        }
    }
    packages.sort_by(|left, right| left.name.cmp(&right.name));
    if packages.windows(2).any(|pair| pair[0].name == pair[1].name) {
        return Err("duplicate locked package name".into());
    }
    Ok(packages)
}

pub(super) fn report_tree_restore(package: &Package, progress: Option<&progress::PackageProgress>) {
    let line = format!(
        "  - Installing {} ({}): Restoring cached archive",
        package.name, package.version
    );
    if let Some(progress) = progress {
        progress.println(line);
    } else {
        eprintln!("{line}");
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract_package(
    package: &Package,
    archive: &Path,
    work: &Path,
    destination: &Path,
    trees: Option<&super::tree_cache::TreeCache>,
    slots: &download::ExtractionSlots,
    report: bool,
    progress: Option<&progress::PackageProgress>,
) -> Result<()> {
    let dist_type = package.dist_type();
    if dist_type == "file" {
        let _slot = slots.acquire();
        fs::create_dir_all(destination)?;
        if report {
            let line = format!(
                "  - Installing {} ({}): Extracting archive",
                package.name, package.version
            );
            if let Some(progress) = progress {
                progress.println(line);
            } else {
                eprintln!("{line}");
            }
        }
        let filename = dist_url_basename(&package.url);
        let target = destination.join(filename);
        fs::copy(archive, &target)?;
        #[cfg(unix)]
        if let Some(bins) = package.metadata.get("bin").and_then(Value::as_array) {
            use std::os::unix::fs::PermissionsExt;
            for bin in bins.iter().filter_map(Value::as_str) {
                let bin_path = destination.join(bin);
                if bin_path.is_file()
                    && let Ok(meta) = fs::metadata(&bin_path)
                {
                    let mut perms = meta.permissions();
                    perms.set_mode(perms.mode() | 0o111);
                    let _ = fs::set_permissions(&bin_path, perms);
                }
            }
        }
        return Ok(());
    }
    let key = (dist_type == "zip")
        .then(|| trees.and_then(|cache| cache.key(archive)))
        .flatten();
    if let (Some(cache), Some(key)) = (trees, &key)
        && cache.restore(key, destination, work)
    {
        if report {
            report_tree_restore(package, progress);
        }
        return Ok(());
    }
    // Download and cache lookups can overlap, while extraction and the resulting
    // filesystem writes use a separate concurrency budget.
    let _slot = slots.acquire();
    fs::create_dir_all(destination.parent().expect("package has a vendor"))?;
    if report {
        let line = format!(
            "  - Installing {} ({}): Extracting archive",
            package.name, package.version
        );
        if let Some(progress) = progress {
            progress.println(line);
        } else {
            eprintln!("{line}");
        }
    }
    let extracted = tempfile::tempdir_in(work)?;
    let payload = extracted.path().join("contents");
    fs::create_dir(&payload)?;
    match dist_type {
        "zip" => zip_extract::extract(archive, &payload)
            .map_err(|error| format!("{}: ZIP extraction failed: {error}", package.name))?,
        "tar" => extract_tar(package, archive, &payload)?,
        "xz" => extract_xz(
            package,
            std::io::BufReader::new(File::open(archive)?),
            &payload,
        )?,
        "gzip" => extract_gzip(package, archive, &payload)?,
        "phar" => extract_phar(package, archive, &payload)?,
        "rar" => extract_rar(package, archive, &payload)?,
        other => {
            return Err(format!("{}: unsupported distribution type {other}", package.name).into());
        }
    }
    // ZIP already stripped a single wrapper while validating symlinks.
    let source = if dist_type == "zip" {
        payload
    } else {
        let mut entries = payload.read_dir()?;
        match (entries.next().transpose()?, entries.next().transpose()?) {
            (Some(entry), None) if entry.file_type()?.is_dir() => entry.path(),
            _ => payload,
        }
    };
    fs::rename(source, destination)?;
    if let (Some(cache), Some(key)) = (trees, &key) {
        cache.store(key, destination);
    }
    Ok(())
}

fn collect_wave_dependencies(packages: &[Package], seeds: &HashSet<String>) -> HashSet<String> {
    let mut selected = seeds.clone();
    let mut pending: Vec<String> = seeds.iter().cloned().collect();
    while let Some(name) = pending.pop() {
        let Some(pkg) = packages.iter().find(|p| p.name == name) else {
            continue;
        };
        if let Some(reqs) = pkg.metadata.get("require").and_then(Value::as_object) {
            for dep in reqs.keys() {
                let dep = dep.to_ascii_lowercase();
                if lockfile::is_platform(&dep) {
                    continue;
                }
                for candidate in packages {
                    let provides = candidate.name == dep
                        || candidate
                            .metadata
                            .get("provide")
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.keys().any(|k| k.eq_ignore_ascii_case(&dep)))
                        || candidate
                            .metadata
                            .get("replace")
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.keys().any(|k| k.eq_ignore_ascii_case(&dep)));
                    if provides && selected.insert(candidate.name.clone()) {
                        pending.push(candidate.name.clone());
                    }
                }
            }
        }
    }
    selected
}

#[allow(clippy::too_many_arguments)]
fn install_early_wave(
    root: &Path,
    vendor_dir: &Path,
    vendor: &Path,
    bin_dir: &Path,
    full_bins: bool,
    manifest: &Value,
    lock: &Value,
    all_packages: &[Package],
    wave_packages: &[&Package],
    wave_plugins: &[super::plugin::Plugin],
    previous: Option<&Value>,
    options: &Options,
    scripts: &mut Scripts<'_>,
) -> Result<()> {
    let _ = all_packages;
    let wave_owned: Vec<Package> = wave_packages
        .iter()
        .map(|p| Package {
            name: p.name.clone(),
            version: p.version.clone(),
            normalized: p.normalized.clone(),
            install_path: p.install_path.clone(),
            custom_install_path: p.custom_install_path.clone(),
            url: p.url.clone(),
            checksum: p.checksum.clone(),
            git: p.git.as_ref().and_then(|_| {
                p.metadata
                    .get("source")
                    .and_then(git_source::Source::from_lock)
            }),
            dev: p.dev,
            metadata: p.metadata.clone(),
        })
        .collect();
    let wave_names: HashSet<String> = wave_owned.iter().map(|p| p.name.clone()).collect();
    let plan = transaction::Plan::build(
        root,
        vendor_dir,
        vendor,
        previous,
        &wave_owned,
        false,
        false,
        None,
    )?;
    if plan.downloads.is_empty() && !wave_plugins.is_empty() {
        scripts.activate_plugins(vendor, wave_plugins)?;
        return Ok(());
    }
    for package in &plan.downloads {
        super::plugin::validate_download(package)?;
    }
    let parent = vendor.parent().expect("vendor has a parent");
    let (local, remote): (Vec<_>, Vec<_>) = plan
        .downloads
        .iter()
        .copied()
        .partition(|package| package.is_path_dist());
    let auth = if remote.is_empty() {
        Auth::default()
    } else {
        Auth::load(root, manifest)?
    };
    let secure_http = manifest
        .pointer("/config/secure-http")
        .and_then(Value::as_bool)
        != Some(false);
    let cache = (!options.no_cache)
        .then(|| Cache::from_config(root, manifest))
        .flatten();
    let git_cache = (!options.no_cache)
        .then(|| CachePaths::from_config(root, manifest).vcs)
        .flatten()
        .map(|path| git_source::Cache {
            path,
            read_only: cache::read_only(manifest),
        });
    let work = tempfile::tempdir_in(parent)?;
    let sibling = wave_owned
        .iter()
        .any(Package::is_path_dist)
        .then(|| tempfile::tempdir_in(parent))
        .transpose()?;
    let staging = if let Some(sibling) = &sibling {
        fs::remove_dir(sibling.path())?;
        sibling.path().to_owned()
    } else {
        work.path().join("vendor")
    };
    let incremental = previous.is_some() && vendor.is_dir();
    if incremental {
        fs::create_dir(&staging)?;
    } else {
        plan.prepare(root, vendor, &staging, bin_dir)?;
    }
    for package in local {
        path_repository::install(root, vendor, Some(&staging), package)?;
    }
    download::install_with_hooks_labeled(
        &remote,
        work.path(),
        root,
        Some(&staging),
        secure_http,
        &auth,
        cache.as_ref(),
        git_cache.as_ref(),
        Some(scripts),
        Some(("Installing plugins", "Installed plugins")),
    )?;
    binary::install(
        root,
        vendor_dir,
        &staging,
        bin_dir,
        wave_owned.iter(),
        previous.is_none(),
        full_bins,
    )?;
    metadata::write_inventory(
        root,
        &staging.join("composer"),
        vendor_dir,
        manifest,
        lock,
        &wave_owned,
        !options.no_dev,
        None,
    )?;
    if incremental && let Some(prev) = previous {
        // Preserve already-installed non-wave entries in installed.json so Wave 2
        // does not mistake unchanged packages for fresh installs.
        let staged_path = staging.join("composer/installed.json");
        let mut staged = read_json(&staged_path)?;
        if let (Some(prev_pkgs), Some(staged_pkgs)) = (
            prev["packages"].as_array(),
            staged["packages"].as_array_mut(),
        ) {
            for entry in prev_pkgs {
                if let Some(name) = entry["name"].as_str()
                    && !wave_names.contains(&name.to_ascii_lowercase())
                {
                    staged_pkgs.push(entry.clone());
                }
            }
            staged_pkgs.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        }
        fs::write(
            &staged_path,
            format!("{}\n", serde_json::to_string_pretty(&staged)?),
        )?;
    }
    for plugin in wave_plugins {
        if scripts.active_plugin_names().contains(&plugin.name) {
            scripts.retire_plugin(&plugin.name, false)?;
        }
    }
    if incremental {
        let changed: Vec<PathBuf> = plan
            .downloads
            .iter()
            .filter(|package| package.custom_install_path.is_none())
            .map(|package| package.base_path().to_owned())
            .collect();
        transaction::publish_reinstall(vendor, &staging, |transaction| {
            for path in &changed {
                transaction.replace(path, true)?;
            }
            for file in ["installed.json", "installed.php", "InstalledVersions.php"] {
                transaction.replace_metadata(&Path::new("composer").join(file))?;
            }
            scripts.activate_plugins(vendor, wave_plugins)?;
            Ok(())
        })?;
    } else {
        transaction::publish_with(&staging, vendor, || {
            scripts.activate_plugins(vendor, wave_plugins)
        })?;
    }
    Ok(())
}

fn normalize_custom_path(root: &Path, raw: &str) -> PathBuf {
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            part => normalized.push(part),
        }
    }
    normalized
}

fn resolve_custom_install_paths(
    root: &Path,
    vendor_dir: &Path,
    packages: &mut [Package],
    scripts: &mut Scripts<'_>,
) -> Result<()> {
    if !scripts.has_custom_installers()? {
        return Ok(());
    }
    let vendor_abs = root.join(vendor_dir);
    for package in packages.iter_mut() {
        if package.is_metapackage() {
            continue;
        }
        let Some(raw) = scripts.resolve_install_path(&Value::Object(package.metadata.clone()))?
        else {
            continue;
        };
        let normalized = normalize_custom_path(root, &raw);
        if let Ok(inside) = normalized.strip_prefix(&vendor_abs)
            && !inside.as_os_str().is_empty()
        {
            package.install_path = inside.to_path_buf();
            package.custom_install_path = None;
            continue;
        }
        package.custom_install_path = Some(normalized);
    }
    Ok(())
}

fn dist_url_basename(url: &str) -> String {
    let path = url::Url::parse(url)
        .ok()
        .map(|parsed| parsed.path().to_owned())
        .unwrap_or_else(|| url.to_owned());
    path.replace('\\', "/")
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .unwrap_or("file")
        .to_owned()
}

fn dist_url_filename_stem(url: &str) -> String {
    let path = url::Url::parse(url)
        .ok()
        .map(|parsed| parsed.path().to_owned())
        .unwrap_or_else(|| url.to_owned());
    let base = path
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("archive")
        .to_owned();
    Path::new(&base)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .unwrap_or(&base)
        .to_owned()
}

fn extract_tar(package: &Package, archive: &Path, payload: &Path) -> Result<()> {
    use std::io::{self, BufRead, BufReader, Read};

    fn unpack(input: &mut dyn Read, payload: &Path) -> io::Result<()> {
        let mut tar = tar::Archive::new(input);
        tar.set_preserve_permissions(true);
        tar.unpack(payload)
    }

    let mut file = BufReader::new(File::open(archive)?);
    let magic = file.fill_buf()?;
    let (format, result) = if magic.starts_with(&[0x1f, 0x8b]) {
        (
            "tar.gz",
            unpack(&mut flate2::bufread::GzDecoder::new(file), payload),
        )
    } else if magic.starts_with(b"BZh") {
        let mut decoder = bzip2::bufread::MultiBzDecoder::new(file);
        // TAR stops at the first zero header. Finish the compressed stream
        // so a truncated trailer or failed checksum also rejects the install.
        let result = unpack(&mut decoder, payload)
            .and_then(|()| io::copy(&mut decoder, &mut io::sink()).map(|_| ()));
        ("tar.bz2", result)
    } else if magic.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0x00]) {
        return extract_xz(package, file, payload);
    } else {
        ("tar", unpack(&mut file, payload))
    };
    result.map_err(|error| format!("{}: {format} extraction failed: {error}", package.name))?;
    Ok(())
}

// macOS treats link permissions separately. O_SYMLINK opens the link
// itself even when the target does not exist.
#[cfg(target_os = "macos")]
fn set_link_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let link = File::options()
        .read(true)
        .custom_flags(libc::O_SYMLINK)
        .open(path)?;
    link.set_permissions(fs::Permissions::from_mode(mode))
}

fn unpack_xz(input: impl std::io::Read, payload: &Path) -> std::io::Result<()> {
    use std::io;
    use std::os::unix::fs::PermissionsExt;

    // Accept concatenated streams. Bound each active decoder's dictionary
    // and overhead, leaving room for the 64 MiB dictionary of preset 9.
    let mut decoder = lzma_rust2::XzReader::new_mem_limit(input, true, 128 * 1024);
    let mut tar = tar::Archive::new(&mut decoder);
    // System tar masks permissions and drops setuid and setgid. The staging
    // directory was just created under the process umask.
    let allowed = payload.metadata()?.permissions().mode() & 0o777;
    tar.set_mask(!allowed & 0o777);
    #[cfg(not(target_os = "macos"))]
    tar.unpack(payload)?;
    #[cfg(target_os = "macos")]
    {
        // tar::Archive::unpack skips link modes. Apply each one immediately
        // after unpack_in validates the parent and creates the link, before
        // a later archive member can replace it or any ancestor.
        let root = payload.canonicalize()?;
        let mut directories = Vec::new();
        for entry in tar.entries()? {
            let mut entry = entry?;
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                directories.push(entry);
            } else if entry.unpack_in(&root)? && kind.is_symlink() {
                let path = entry.path()?;
                let relative = path.strip_prefix("/").unwrap_or(&path);
                if relative.file_name().is_some() {
                    set_link_mode(&root.join(relative), entry.header().mode()? & allowed)?;
                }
            }
        }
        // As in Archive::unpack, apply directory modes after their children.
        directories.sort_by(|a, b| b.path_bytes().cmp(&a.path_bytes()));
        for mut entry in directories {
            entry.unpack_in(&root)?;
        }
    }
    // TAR ends before the XZ footer. Drain the stream to check the block
    // checksum, index and trailer before publishing the staged directory.
    io::copy(tar.into_inner(), &mut io::sink())?;
    Ok(())
}

fn extract_xz(package: &Package, input: impl std::io::Read, payload: &Path) -> Result<()> {
    unpack_xz(input, payload)
        .map_err(|error| format!("{}: tar.xz extraction failed: {error}", package.name))?;
    Ok(())
}

fn extract_gzip(package: &Package, archive: &Path, payload: &Path) -> Result<()> {
    let filename = dist_url_filename_stem(&package.url);
    let mut decoder = flate2::read::GzDecoder::new(File::open(archive)?);
    let mut out = File::create(payload.join(filename))?;
    std::io::copy(&mut decoder, &mut out)
        .map_err(|error| format!("{}: gzip extraction failed: {error}", package.name))?;
    Ok(())
}

fn extract_phar(package: &Package, archive: &Path, payload: &Path) -> Result<()> {
    let mut vm = php_cli::build_vm(&[]);
    if !vm.repl_start() {
        vm.shutdown();
        return Err(format!(
            "{}: failed to start PHP VM for phar extraction",
            package.name
        )
        .into());
    }
    let code = format!(
        "(new \\Phar({}) )->extractTo({}, null, true);",
        super::metadata::php_string(&archive.to_string_lossy()),
        super::metadata::php_string(&payload.to_string_lossy()),
    );
    vm.repl_eval_named(code.as_bytes(), b"Composer PharDownloader");
    let err = vm.exception.is_some().then(|| {
        vm.uncaught_exception();
        format!("{}: phar extraction failed", package.name)
    });
    vm.shutdown();
    if let Some(err) = err {
        return Err(err.into());
    }
    Ok(())
}

fn extract_rar(package: &Package, archive: &Path, payload: &Path) -> Result<()> {
    let output = Command::new("unrar")
        .arg("x")
        .arg("-inul")
        .arg("--")
        .arg(archive)
        .arg(payload)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(format!(
            "{}: unrar extraction failed: {}",
            package.name,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into()),
        Err(_) => Err(format!(
            "{}: Could not decompress the archive, install unrar.",
            package.name
        )
        .into()),
    }
}
