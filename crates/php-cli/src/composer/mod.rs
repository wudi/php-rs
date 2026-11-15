mod install;
mod metadata;
mod version;

use std::ffi::OsString;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn dispatch(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    if args.next()?.to_str()? != "composer" {
        return None;
    }

    let result = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("install" | "i") => install::run(args),
        None | Some("--help" | "-h") => {
            install::help();
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("php-rs Composer {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(command) => Err(format!("unsupported Composer command: {command}").into()),
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("php-rs composer: {error}");
            ExitCode::FAILURE
        }
    })
}
