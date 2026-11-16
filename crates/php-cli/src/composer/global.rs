use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::OnceLock;

use super::{Result, composer_home, run_command};

static HOME: OnceLock<PathBuf> = OnceLock::new();

pub(super) fn home() -> Option<&'static Path> {
    HOME.get().map(PathBuf::as_path)
}

pub(super) fn run(
    mut options: Vec<OsString>,
    mut args: impl Iterator<Item = OsString>,
) -> Result<ExitCode> {
    let command = loop {
        let arg = args.next().ok_or("global requires a Composer command")?;
        let text = arg.to_str().ok_or("Composer command must be UTF-8")?;
        match text {
            "-h" | "--help" => {
                println!("Usage: php-rs composer global <command> [<args>...]");
                return Ok(ExitCode::SUCCESS);
            }
            "-V" | "--version" => return run_command(Some(text), std::iter::empty()),
            "-d" | "--working-dir" => {
                options.push(arg);
                options.push(args.next().ok_or("missing working directory")?);
            }
            "--no-ansi" | "--ansi" | "--no-interaction" | "-n" | "--no-plugins"
            | "--no-scripts" | "--no-cache" => options.push(arg),
            text if text.starts_with("--working-dir=") => options.push(arg),
            text if text.starts_with('-') => {
                return Err(format!("unsupported global option: {text}").into());
            }
            _ => break arg,
        }
    };
    let directory = composer_home().ok_or("unable to determine the Composer home directory")?;
    fs::create_dir_all(&directory).map_err(|error| {
        format!(
            "could not create Composer home {}: {error}",
            directory.display()
        )
    })?;
    let absolute = directory.canonicalize()?;
    env::set_current_dir(&absolute).map_err(|error| {
        format!(
            "could not switch to Composer home {}: {error}",
            absolute.display()
        )
    })?;
    HOME.set(absolute)
        .map_err(|_| "Composer home was already set")?;
    eprintln!("Changed current directory to {}", directory.display());
    run_command(command.to_str(), options.into_iter().chain(args))
}
