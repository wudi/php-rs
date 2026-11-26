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
mod cli;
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
mod package_events;
mod path_repository;
mod platform;
mod platform_install;
mod plugin;
mod preference;
mod progress;
mod refresh;
mod reinstall;
mod remove;
mod repository;
mod repository_config;
mod require;
mod root_package;
mod script_callbacks;
mod script_services;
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
            if let Some(exit) = error.downcast_ref::<script_callbacks::RequestExit>() {
                return Some(exit.0);
            }
            eprintln!("php-rs composer: {error}");
            ExitCode::FAILURE
        }
    })
}

fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut global = Vec::new();
    let mut has_working_dir = false;
    let command = loop {
        let next = args.next();
        match next.as_deref().and_then(|arg| arg.to_str()) {
            Some("-d" | "--working-dir") => {
                has_working_dir = true;
                global.push(next.expect("matched working directory option"));
                global.push(args.next().ok_or("missing working directory")?);
            }
            Some(option) if option.starts_with("--working-dir=") => {
                has_working_dir = true;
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
    let rest: Vec<OsString> = args.collect();
    let has_rest_dir = rest.iter().any(|arg| {
        arg.to_str()
            .is_some_and(|s| s == "-d" || s == "--working-dir" || s.starts_with("--working-dir="))
    });
    if !has_working_dir
        && !has_rest_dir
        && let Ok(cwd) = env::current_dir()
        && let Some(parent_dir) = cli::find_parent_manifest_dir(&cwd)
    {
        global.push(OsString::from("--working-dir"));
        global.push(parent_dir.into_os_string());
    }
    run_command(
        command.as_deref().and_then(|arg| arg.to_str()),
        global,
        rest,
    )
}

fn run_command(
    command: Option<&str>,
    global: Vec<OsString>,
    rest: Vec<OsString>,
) -> Result<ExitCode> {
    match command {
        None => cli::list(global.into_iter().chain(rest)),
        Some("--help" | "-h") => {
            install::help();
            Ok(ExitCode::SUCCESS)
        }
        Some("--version" | "-V") => {
            println!("php-rs Composer {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Some(command) => match cli::resolve_command(command, &global, &rest) {
            cli::ResolvedCommand::Builtin("global") => global::run(global, rest.into_iter()),
            cli::ResolvedCommand::Builtin(canonical) => {
                let run = builtin_command(canonical)
                    .ok_or_else(|| format!("unsupported Composer command: {command}"))?;
                run(global.into_iter().chain(rest))
            }
            cli::ResolvedCommand::Plugin(name, root) => {
                cli::run_plugin_command(&root, &name, rest.into_iter())
            }
            cli::ResolvedCommand::Script(name) => {
                cli::run_named_script(&name, global.into_iter().chain(rest))
            }
            cli::ResolvedCommand::Ambiguous(candidates) => {
                eprintln!("Command \"{command}\" is ambiguous.");
                eprintln!("Did you mean one of these?");
                for candidate in candidates {
                    eprintln!("    {candidate}");
                }
                Ok(ExitCode::FAILURE)
            }
            cli::ResolvedCommand::Unknown => {
                if command.starts_with('-') || reserved_command(command) {
                    Err(format!("unsupported Composer command: {command}").into())
                } else {
                    scripts::run_named(command, global.into_iter().chain(rest))
                }
            }
        },
    }
}

fn reserved_command(command: &str) -> bool {
    matches!(command, "global" | "g" | "_complete")
        || builtin_command::<std::iter::Empty<OsString>>(command).is_some()
}

fn builtin_command<A: Iterator<Item = OsString>>(
    command: &str,
) -> Option<fn(A) -> Result<ExitCode>> {
    Some(match command {
        "about" => cli::about,
        "list" => cli::list,
        "help" => cli::help,
        "browse" | "home" => cli::browse,
        "completion" => cli::completion,
        "_complete" => cli::complete,
        "self-update" | "selfupdate" => cli::self_update,
        "audit" => audit::run,
        "init" => init::run,
        "archive" => archive::run,
        "config" => config::run,
        "repository" | "repo" => {
            |args| config::actions::run(args, config::actions::Command::Repository)
        }
        "policy" => |args| config::actions::run(args, config::actions::Command::Policy),
        "fund" => fund::run,
        "licenses" => licenses::run,
        "suggests" | "suggest" => suggests::run,
        "status" => status::run,
        "bump" => bump::run,
        "run-script" | "run" => scripts::run,
        "exec" => scripts::exec,
        "validate" => validate::run,
        "diagnose" => diagnose::run,
        "show" | "info" => show::run,
        "search" => search::run,
        "outdated" => |args| outdated::run(args, false),
        "depends" | "why" => |args| depends::run(args, false),
        "prohibits" | "why-not" => |args| depends::run(args, true),
        "check-platform-reqs" => check_platform::run,
        "create-project" => create::run,
        "remove" | "rm" | "uninstall" => remove::run,
        "require" | "r" => require::run,
        "update" | "u" | "upgrade" => update::run,
        "install" | "i" => install::run,
        "reinstall" => reinstall::run,
        "dump-autoload" | "dumpautoload" => dump_autoload::run,
        "clear-cache" | "clearcache" | "cc" => clear_cache::run,
        _ => return None,
    })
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
