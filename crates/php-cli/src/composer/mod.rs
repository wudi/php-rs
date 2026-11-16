mod advisory;
mod archive;
mod audit;
mod auth;
mod autoload;
mod binary;
mod bump;
mod cache;
mod check_platform;
mod clear_cache;
mod config;
mod constraint;
mod cooldown;
mod create;
mod depends;
mod diagnose;
mod download;
mod dump_autoload;
mod fund;
mod git_source;
mod global;
mod init;
mod install;
mod license;
mod licenses;
mod lockfile;
mod metadata;
mod outdated;
mod path_repository;
mod platform;
mod platform_install;
mod preference;
mod refresh;
mod reinstall;
mod remove;
mod repository;
mod repository_config;
mod require;
mod root_package;
mod scripts;
mod search;
mod show;
mod status;
mod suggests;
mod transaction;
mod tree_cache;
mod update;
mod validate;
mod version;

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let shared = from
        .components()
        .zip(to.components())
        .take_while(|(from, to)| from == to)
        .count();
    let mut relative = PathBuf::new();
    for _ in from.components().skip(shared) {
        relative.push("..");
    }
    relative.extend(to.components().skip(shared));
    relative
}

pub(super) fn dispatch(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    if args.next()?.to_str()? != "composer" {
        return None;
    }

    Some(match run(args) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("php-rs composer: {error}");
            ExitCode::FAILURE
        }
    })
}

fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut global = Vec::new();
    let command = loop {
        let next = args.next();
        match next.as_deref().and_then(|arg| arg.to_str()) {
            Some("-d" | "--working-dir") => {
                global.push(next.expect("matched working directory option"));
                global.push(args.next().ok_or("missing working directory")?);
            }
            Some(option) if option.starts_with("--working-dir=") => {
                global.push(next.expect("matched working directory option"));
            }
            _ => break next,
        }
    };
    if matches!(
        command.as_deref().and_then(|arg| arg.to_str()),
        Some("global" | "g")
    ) {
        return global::run(global, args);
    }
    run_command(
        command.as_deref().and_then(|arg| arg.to_str()),
        global.into_iter().chain(args),
    )
}

fn run_command(command: Option<&str>, args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    match command {
        Some("audit") => audit::run(args),
        Some("init") => init::run(args),
        Some("archive") => archive::run(args),
        Some("config") => config::run(args),
        Some("repository" | "repo") => {
            config::actions::run(args, config::actions::Command::Repository)
        }
        Some("policy") => config::actions::run(args, config::actions::Command::Policy),
        Some("fund") => fund::run(args),
        Some("licenses") => licenses::run(args),
        Some("suggests" | "suggest") => suggests::run(args),
        Some("status") => status::run(args),
        Some("bump") => bump::run(args),
        Some("run-script" | "run") => scripts::run(args),
        Some("exec") => scripts::exec(args),
        Some("validate") => validate::run(args),
        Some("diagnose") => diagnose::run(args),
        Some("show" | "info") => show::run(args),
        Some("search") => search::run(args),
        Some("outdated") => outdated::run(args, false),
        Some("depends" | "why") => depends::run(args, false),
        Some("prohibits" | "why-not") => depends::run(args, true),
        Some("check-platform-reqs") => check_platform::run(args),
        Some("create-project") => create::run(args),
        Some("remove" | "rm" | "uninstall") => remove::run(args),
        Some("require" | "r") => require::run(args),
        Some("update" | "u" | "upgrade") => update::run(args),
        Some("install" | "i") => install::run(args),
        Some("reinstall") => reinstall::run(args),
        Some("dump-autoload" | "dumpautoload") => dump_autoload::run(args),
        Some("clear-cache" | "clearcache" | "cc") => clear_cache::run(args),
        None | Some("--help" | "-h") => {
            install::help();
            Ok(ExitCode::SUCCESS)
        }
        Some("--version" | "-V") => {
            println!("php-rs Composer {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Some(command) => Err(format!("unsupported Composer command: {command}").into()),
    }
}

fn composer_home() -> Option<PathBuf> {
    if let Some(home) = global::home() {
        return Some(home.to_owned());
    }
    let env_path = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(home) = env_path("COMPOSER_HOME") {
        return Some(home);
    }
    if cfg!(windows) {
        return env_path("APPDATA").map(|dir| dir.join("Composer"));
    }

    let home = env_path("HOME")?;
    let legacy = home.join(".composer");
    if Path::new("/etc/xdg").is_dir()
        || env::vars_os().any(|(key, _)| key.as_encoded_bytes().starts_with(b"XDG_"))
    {
        let xdg = env_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("composer");
        if xdg.is_dir() || !legacy.is_dir() {
            return Some(xdg);
        }
    }
    Some(legacy)
}

fn manifest_override() -> Option<String> {
    if global::home().is_some() {
        None
    } else {
        env::var("COMPOSER")
            .ok()
            .map(|file| file.trim().to_owned())
            .filter(|file| !file.is_empty())
    }
}

fn manifest_filename() -> String {
    manifest_override().unwrap_or_else(|| "./composer.json".into())
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join(manifest_filename())
}
