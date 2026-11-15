mod autoload;
mod binary;
mod cache;
mod clear_cache;
mod constraint;
mod download;
mod dump_autoload;
mod git_source;
mod install;
mod lockfile;
mod metadata;
mod platform;
mod platform_install;
mod preference;
mod repository;
mod scripts;
mod transaction;
mod tree_cache;
mod update;
mod version;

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

    let result = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("update" | "u" | "upgrade") => update::run(args),
        Some("install" | "i") => install::run(args),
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
    };
    Some(match result {
        Ok(status) => status,
        Err(error) => {
            eprintln!("php-rs composer: {error}");
            ExitCode::FAILURE
        }
    })
}
