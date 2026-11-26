use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};

use super::{
    Result, autoload, binary,
    install::{Package, read_json, valid_package_name, vendor_directory},
    platform_install::Filter,
    scripts::Scripts,
    version,
};

#[derive(Default)]
struct Options {
    directory: PathBuf,
    dev: bool,
    no_dev: bool,
    no_scripts: bool,
    no_plugins: bool,
    no_progress: bool,
    no_ansi: bool,
    quiet: bool,
    verbose: bool,
    autoload: autoload::Options,
    platform: Filter,
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let Some(mut options) = parse_options(args)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let _progress_scope = super::progress::enter(super::progress::Settings {
        no_progress: options.no_progress,
        no_ansi: options.no_ansi,
        quiet: options.quiet,
        verbose: options.verbose,
    });
    let root = options.directory.canonicalize()?;
    let manifest_file = super::manifest_path(&root);
    let source = fs::read(&manifest_file)?;
    let manifest = super::install::json_from_bytes(&manifest_file, &source)?;
    options.autoload.enable_config(&manifest);
    options.autoload.manifest_path = Some(manifest_file.clone());
    let project_lock = if manifest["config"]["lock"] != false
        && (!options.autoload.dry_run || !options.no_plugins)
    {
        let path = super::lockfile::path_for_manifest(&manifest_file);
        super::update::read_optional(&path)?
            .map(|bytes| super::install::json_from_bytes(&path, &bytes))
            .transpose()?
    } else {
        None
    };
    if !options.autoload.dry_run
        && let Some(lock) = &project_lock
    {
        options.autoload.lock_hash = lock["content-hash"].as_str().map(str::to_owned);
    }
    if options.autoload.strict_psr && !options.autoload.optimize {
        return Err("--strict-psr mode only works with optimized autoloader, use --optimize or --classmap-authoritative if you want a strict return value.".into());
    }
    if options.autoload.strict_ambiguous && !options.autoload.optimize {
        return Err("--strict-ambiguous mode only works with optimized autoloader, use --optimize or --classmap-authoritative if you want a strict return value.".into());
    }
    if options.dev && options.no_dev {
        return Err(
            "You can not use both --no-dev and --dev as they conflict with each other.".into(),
        );
    }
    let vendor_dir = vendor_directory(&manifest)?;
    let vendor = root.join(&vendor_dir);
    let composer = vendor.join("composer");
    for directory in [&vendor, &composer] {
        if fs::symlink_metadata(directory).is_ok_and(|metadata| !metadata.is_dir()) {
            return Err(format!("{} must be a real directory", directory.display()).into());
        }
    }
    let installed = composer.join("installed.json");
    let mut lock = None;
    if !options.autoload.dry_run {
        let parent = vendor.parent().expect("vendor has a parent");
        lock = Some(super::install::acquire_vendor_lock(parent)?);
    }
    let inventory = match installed.try_exists() {
        Ok(true) => read_json(&installed)?,
        Ok(false) => json!({"packages": [], "dev": false}),
        Err(error) => return Err(error.into()),
    };
    let dev = options.dev || (!options.no_dev && inventory["dev"].as_bool().unwrap_or(false));
    let mut packages = installed_packages(&inventory, &vendor)?;
    // Composer purges inventory entries whose package directories disappeared
    // when it opens the local repository. The installed.json file stays intact.
    packages.retain(|package| {
        package.is_metapackage() || package.physical_path(&root, &vendor).exists()
    });
    if !dev {
        packages.retain(|package| !package.dev);
    }

    let description = if options.autoload.authoritative {
        "optimized autoload files (authoritative)"
    } else if options.autoload.optimize {
        "optimized autoload files"
    } else {
        "autoload files"
    };
    println!("Generating {description}");
    let bin_dir = binary::directory(&manifest, &root, &vendor_dir)?;
    let mut scripts = Scripts::new(
        &manifest,
        &root,
        vendor.join(bin_dir),
        !options.no_scripts,
        dev,
    );
    scripts.enable_plugin_events();
    if !options.no_plugins {
        let plugins = super::plugin::allowed(
            &root,
            &source,
            project_lock.as_ref(),
            super::plugin::installed_entries(Some(&inventory), &vendor),
        )?;
        scripts.activate_plugins(&vendor, &plugins)?;
    }
    // User hooks may invoke Composer themselves.
    if scripts.has_listener("pre-autoload-dump")? {
        drop(lock.take());
    }
    let status = scripts.dispatch_autoload("pre-autoload-dump", options.autoload.optimize)?;
    if status != ExitCode::SUCCESS {
        return Ok(status);
    }
    let spinner = super::progress::Spinner::start(format!("Generating {description}"));
    let report = autoload::write(
        &root,
        &vendor,
        &vendor_dir,
        &manifest,
        &packages,
        dev,
        &options.platform,
        &options.autoload,
    )?;
    spinner.clear();
    drop(lock);
    if !options.autoload.dry_run {
        let status = scripts.dispatch_autoload("post-autoload-dump", options.autoload.optimize)?;
        if status != ExitCode::SUCCESS {
            return Ok(status);
        }
    }
    if options.autoload.optimize {
        println!(
            "Generated {description} containing {} classes",
            report.classes
        );
    } else {
        println!("Generated {description}");
    }
    if options.autoload.strict_psr && report.psr_violations {
        Ok(ExitCode::FAILURE)
    } else if options.autoload.strict_ambiguous && report.ambiguous {
        Ok(ExitCode::from(2))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

pub(super) fn installed_packages(inventory: &Value, vendor: &Path) -> Result<Vec<Package>> {
    let entries = inventory
        .as_array()
        .or_else(|| inventory["packages"].as_array())
        .ok_or("invalid installed package inventory")?;
    let dev_packages: HashSet<_> = inventory["dev-package-names"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut packages = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry["name"]
            .as_str()
            .filter(|name| valid_package_name(name))
            .ok_or("invalid installed package name")?
            .to_ascii_lowercase();
        let pretty = entry["version"]
            .as_str()
            .ok_or("installed package has no version")?;
        let (path, custom_install_path) = if let Some(path) = entry["install-path"].as_str() {
            let absolute = vendor.join("composer").join(path);
            let mut normalized = PathBuf::new();
            for component in absolute.components() {
                match component {
                    Component::ParentDir => {
                        normalized.pop();
                    }
                    Component::CurDir => {}
                    part => normalized.push(part),
                }
            }
            if let Ok(rel) = normalized.strip_prefix(vendor) {
                (rel.to_path_buf(), None)
            } else {
                (PathBuf::from(&name), Some(normalized))
            }
        } else {
            (PathBuf::from(&name), None)
        };
        packages.push(Package {
            dev: dev_packages.contains(name.as_str()),
            name,
            version: pretty.to_owned(),
            normalized: entry["version_normalized"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| version::normalize(pretty))
                .ok_or("invalid installed package version")?,
            install_path: path,
            custom_install_path,
            url: String::new(),
            checksum: String::new(),
            git: None,
            metadata: entry
                .as_object()
                .expect("named package is an object")
                .clone(),
        });
    }
    Ok(packages)
}

fn parse_options(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>> {
    let mut options = Options {
        directory: ".".into(),
        ..Options::default()
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer dump-autoload [--optimize] [--classmap-authoritative] [--no-dev]"
                );
                return Ok(None);
            }
            Some("--optimize" | "-o") => options.autoload.optimize = true,
            Some("--apcu") => options.autoload.apcu = true,
            Some("--apcu-prefix") => {
                let prefix = args.next().ok_or("missing --apcu-prefix value")?;
                options.autoload.apcu_prefix =
                    Some(prefix.into_string().map_err(|_| "invalid APCu prefix")?);
            }
            Some(arg) if arg.starts_with("--apcu-prefix=") => {
                options.autoload.apcu_prefix = Some(arg["--apcu-prefix=".len()..].into());
            }
            Some("--classmap-authoritative" | "-a") => options.autoload.authoritative = true,
            Some("--strict-ambiguous") => options.autoload.strict_ambiguous = true,
            Some("--strict-psr") => options.autoload.strict_psr = true,
            Some("--dry-run") => options.autoload.dry_run = true,
            Some("--dev") => options.dev = true,
            Some("--no-dev") => options.no_dev = true,
            Some("--no-scripts") => options.no_scripts = true,
            Some("--no-plugins") => options.no_plugins = true,
            Some("--ignore-platform-reqs") => options.platform.all = true,
            Some("--ignore-platform-req") => {
                let name = args.next().ok_or("missing platform requirement")?;
                options
                    .platform
                    .add(name.to_str().ok_or("invalid platform requirement")?)?;
            }
            Some(arg) if arg.starts_with("--ignore-platform-req=") => {
                options
                    .platform
                    .add(&arg["--ignore-platform-req=".len()..])?;
            }
            Some("--working-dir" | "-d") => {
                options.directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(arg) if arg.starts_with("--working-dir=") => {
                options.directory = arg["--working-dir=".len()..].into();
            }
            Some("--no-interaction" | "-n" | "--no-cache") => {}
            Some("--no-progress") => options.no_progress = true,
            Some("--no-ansi") => options.no_ansi = true,
            Some("--ansi") => options.no_ansi = false,
            Some("--quiet" | "-q") => options.quiet = true,
            Some("-v" | "-vv" | "-vvv" | "--verbose") => options.verbose = true,
            _ => {
                return Err(format!(
                    "unsupported dump-autoload option: {}",
                    arg.to_string_lossy()
                )
                .into());
            }
        }
    }
    Ok(Some(options))
}
