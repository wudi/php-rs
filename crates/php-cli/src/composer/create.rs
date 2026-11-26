use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use indexmap::IndexMap;
use serde_json::{Value, json};

use super::{
    Result,
    auth::Auth,
    cache::{self, Cache, CachePaths},
    composer_home, download, git_source, install,
    lockfile::{Json, is_platform},
    path_repository,
    preference::Preferences,
    update, version,
};

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut install_args = Vec::new();
    let mut positionals = Vec::new();
    let mut repositories = Vec::new();
    let mut required = IndexMap::new();
    let mut stability = None;
    let (mut no_install, mut add_repository, mut keep_vcs, mut insecure, mut no_blocking) =
        (false, false, false, false, false);
    let mut no_audit = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer create-project [package[:version] [directory [version]]] [--repository URL|JSON] [--no-install]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("--") => {
                positionals.extend(args);
                break;
            }
            Some("--repository" | "--repository-url") => {
                repositories.push(repository(&argument(&mut args)?)?)
            }
            Some(value) if value.starts_with("--repository=") => {
                repositories.push(repository(&value["--repository=".len()..])?)
            }
            Some("--stability" | "-s") => stability = Some(argument(&mut args)?),
            Some(value) if value.starts_with("--stability=") => {
                stability = Some(value["--stability=".len()..].into())
            }
            Some("--require") => add_requirement(&mut required, &argument(&mut args)?)?,
            Some(value) if value.starts_with("--require=") => {
                add_requirement(&mut required, &value["--require=".len()..])?
            }
            Some("--add-repository") => add_repository = true,
            Some("--keep-vcs") => keep_vcs = true,
            Some("--no-audit") => no_audit = true,
            Some("--remove-vcs") => {}
            Some("--no-install") => no_install = true,
            Some("--no-secure-http") => insecure = true,
            Some("--no-blocking" | "--no-security-blocking") => no_blocking = true,
            Some("--no-custom-installers") => install_args.push("--no-plugins".into()),
            Some(
                "--working-dir"
                | "-d"
                | "--ignore-platform-req"
                | "--prefer-install"
                | "--audit-format"
                | "--apcu-autoloader-prefix",
            ) => {
                install_args.push(arg);
                install_args.push(args.next().ok_or("missing create-project option value")?);
            }
            Some("--dry-run" | "--download-only") => {
                return Err("unsupported create-project option".into());
            }
            Some(value) if value.starts_with('-') => install_args.push(arg),
            _ => positionals.push(arg),
        }
    }
    if positionals.len() > 3 {
        return Err("too many arguments for create-project".into());
    }
    let Some(mut options) = install::parse_options(install_args.into_iter())? else {
        return Ok(ExitCode::SUCCESS);
    };
    let _progress_scope = super::progress::enter(options.progress_settings());
    options.audit.for_update(no_audit)?;
    let cwd = options.directory.canonicalize()?;
    let mut root = cwd.clone();
    let mut installed_from_git = false;
    if let Some(package) = positionals.first() {
        let package = package.to_str().ok_or("invalid project package name")?;
        let (name, inline) = split_requirement(package);
        let name = name.to_ascii_lowercase();
        if !install::valid_package_name(&name) {
            return Err(format!("invalid project package name: {name}").into());
        }
        let requirement = positionals
            .get(2)
            .map(|value| value.to_str().ok_or("invalid project version"))
            .transpose()?
            .or(inline)
            .unwrap_or("*");
        let stability = stability
            .as_deref()
            .map(|input| {
                update::stability_name(input)
                    .ok_or_else(|| format!("invalid project stability: {input}"))
            })
            .transpose()?
            .unwrap_or_else(|| inferred_stability(requirement));
        let target = positionals
            .get(1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(name.split_once('/').expect("valid package name").1));
        root = cwd.join(target);
        check_destination(&root)?;
        let mut selector = match composer_home() {
            Some(home) => update::read_optional(&cwd.join(home).join("config.json"))?
                .map(|source| serde_json::from_slice(&source))
                .transpose()?
                .unwrap_or_else(|| json!({})),
            None => json!({}),
        };
        if let Some(fields) = selector.as_object_mut() {
            fields.remove("repositories");
        }
        selector["require"] = json!({&name: requirement});
        if !repositories.is_empty() {
            selector["repositories"] = json!(repositories);
            selector["repositories"]
                .as_array_mut()
                .expect("repository list")
                .push(json!({"packagist.org": false}));
        }
        if insecure {
            selector["config"]["secure-http"] = json!(false);
        }
        let source = serde_json::to_vec(&selector)?;
        let selected = update::select_project(
            &cwd,
            &source,
            &selector,
            &name,
            requirement,
            stability,
            &options,
            no_blocking,
        )?;
        let preference = Preferences::new(&cwd, &source, &selector, options.preference)?;
        let package = install::locked_packages(
            &json!({"packages": [selected], "packages-dev": []}),
            &options,
            &preference,
        )?
        .pop()
        .ok_or("project has no installable package")?;
        if package.is_metapackage() {
            return Err("a metapackage cannot be installed as a project".into());
        }
        options.root_version = Some(package.version.clone());
        let parent = root.parent().ok_or("project directory has no parent")?;
        fs::create_dir_all(parent)?;
        let work = tempfile::tempdir_in(parent)?;
        let staging = work.path().join("payload");
        fs::create_dir(&staging)?;
        let payload = staging.join(&package.install_path);
        if package.is_path_dist() {
            let mut package = package;
            // A project has independent files, including its vendor tree.
            package
                .metadata
                .insert("transport-options".into(), json!({"symlink": false}));
            path_repository::install(&cwd, &root, Some(&staging), &package)?;
        } else {
            let auth = Auth::load(&cwd, &selector)?;
            let cache = (!options.no_cache)
                .then(|| Cache::from_config(&cwd, &selector))
                .flatten();
            let git_cache = (!options.no_cache)
                .then(|| CachePaths::from_config(&cwd, &selector).vcs)
                .flatten()
                .map(|path| git_source::Cache {
                    path,
                    read_only: cache::read_only(&selector),
                });
            let fallbacks = download::install(
                &[&package],
                work.path(),
                Some(&staging),
                selector["config"]["secure-http"] != false,
                &auth,
                cache.as_ref(),
                git_cache.as_ref(),
            )?;
            installed_from_git = package.git.is_some() && fallbacks.is_empty();
        }
        install::read_json(&payload.join("composer.json"))?;
        update_manifest(
            &payload.join("composer.json"),
            add_repository.then_some(repositories.as_slice()),
            &required,
        )?;
        fs::rename(payload, &root)?;
        // A freshly created template uses its own standard composer.json.
        options.manifest_path = Some(root.join("composer.json"));
        eprintln!("Created project in {}", root.display());
    } else {
        update_manifest(
            &options.project_manifest(&root),
            add_repository.then_some(repositories.as_slice()),
            &required,
        )?;
    }

    let manifest_path = options.project_manifest(&root);
    let manifest = install::read_json(&manifest_path)?;
    let mut script_options = install::Options::default();
    script_options.no_dev = options.no_dev;
    script_options.no_scripts = options.no_scripts;
    script_options.root_version = options.root_version.clone();
    script_options.manifest_path = options.manifest_path.clone();
    let mut scripts = install::scripts(&root, &manifest, &script_options)?;
    let status = scripts.dispatch("post-root-package-install")?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    if !no_install {
        let status = install::run_in_project(&root, options, no_blocking)?;
        if status != ExitCode::SUCCESS {
            return Ok(status);
        }
    }
    if installed_from_git && !keep_vcs {
        fs::remove_dir_all(root.join(".git"))?;
    }
    scripts.dispatch("post-create-project-cmd")
}

fn argument(args: &mut impl Iterator<Item = OsString>) -> Result<String> {
    args.next()
        .ok_or("missing create-project option value")?
        .into_string()
        .map_err(|_| "create-project option value must be UTF-8".into())
}

fn split_requirement(value: &str) -> (&str, Option<&str>) {
    value
        .split_once([':', '=', ' '])
        .map_or((value, None), |(name, constraint)| {
            (name, Some(constraint.trim()))
        })
}

fn add_requirement(requirements: &mut IndexMap<String, String>, value: &str) -> Result<()> {
    let (name, version) = split_requirement(value);
    let name = name.to_ascii_lowercase();
    if !install::valid_package_name(&name) && !is_platform(&name) {
        return Err(format!("invalid required package: {name}").into());
    }
    requirements.insert(name, version.unwrap_or("*").to_owned());
    Ok(())
}

fn repository(value: &str) -> Result<Value> {
    if value.starts_with('{') {
        let repository: Value = serde_json::from_str(value)?;
        return Ok(repository);
    }
    if matches!(value, "false" | "packagist.org=false" | "packagist=false") {
        return Ok(json!({"packagist.org": false}));
    }
    if value.is_empty() {
        return Err("repository URL is empty".into());
    }
    Ok(json!({"type": "composer", "url": value}))
}

fn inferred_stability(requirement: &str) -> u8 {
    if let Some((_, name)) = requirement.rsplit_once('@')
        && let Some(stability) = update::stability_name(name)
    {
        return stability;
    }
    requirement
        .split(['|', ',', ' '])
        .filter_map(|part| version::normalize(part.trim_start_matches(['^', '~', '>', '<', '='])))
        .map(|version| update::version_stability(&version))
        .max()
        .unwrap_or(0)
}

fn check_destination(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_dir() => Err(format!(
            "Cannot create project directory at {}, it exists as a file.",
            path.display()
        )
        .into()),
        Ok(_) if fs::read_dir(path)?.next().is_some() => {
            Err(format!("Project directory {} is not empty.", path.display()).into())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn update_manifest(
    path: &Path,
    repositories: Option<&[Value]>,
    required: &IndexMap<String, String>,
) -> Result<()> {
    let repositories = repositories.unwrap_or_default();
    if repositories.is_empty() && required.is_empty() {
        return Ok(());
    }
    let Json::Object(mut manifest) = serde_json::from_slice(&fs::read(path)?)? else {
        return Err("composer.json must be a JSON object".into());
    };
    if !required.is_empty() {
        let section = manifest
            .entry("require".into())
            .or_insert_with(|| Json::Object(IndexMap::new()));
        let Json::Object(links) = section else {
            return Err("require must be an object".into());
        };
        for (name, version) in required {
            links.insert(name.clone(), Json::Text(version.clone()));
        }
    }
    if !repositories.is_empty() {
        let section = manifest
            .entry("repositories".into())
            .or_insert_with(|| Json::List(Vec::new()));
        for (index, repository) in repositories.iter().enumerate() {
            let repository = serde_json::from_value::<Json>(repository.clone())?;
            match section {
                Json::List(entries) => entries.insert(0, repository),
                Json::Object(entries) => {
                    let mut name = format!("create-project-{index}");
                    while entries.contains_key(&name) {
                        name.push('-');
                    }
                    entries.shift_insert(0, name, repository);
                }
                _ => return Err("repositories must be an array or object".into()),
            }
        }
    }
    update::write_file(path, &Json::Object(manifest).to_pretty_bytes()?)?;
    let lock_path = super::lockfile::path_for_manifest(path);
    if lock_path.try_exists()? {
        fs::remove_file(lock_path)?;
    }
    Ok(())
}
