//! Minimal standalone runtime stub (`php-rs-runtime`) for `.prx` single-file
//! executables and `.prx` archives.
//!
//! Deliberately excludes Composer, `clap`, FPM, built-in HTTP server, and all
//! optional C-library extensions (unless opted in via Cargo features) so
//! `php-rs build --bundle --minimal` emits compact, low-dependency binaries.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use php_engine::builtins::extensions::ExtensionRegistry;
use php_engine::bundle::PrxBundle;

fn main() -> ExitCode {
    php_engine::ps_title::save_ps_args();

    // 1. Embedded single-file executable mode (PRXFOOT1 trailer at EOF).
    if let Ok(exe) = std::env::current_exe() {
        match PrxBundle::open_embedded(&exe) {
            Ok(Some(bundle)) => {
                let args: Vec<OsString> = std::env::args_os().collect();
                return execute_bundle(&bundle, &args);
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("PHP Fatal error: failed to load embedded bundle: {e}");
                return ExitCode::from(254);
            }
        }
    }

    // 2. Direct `.prx` archive execution: `php-rs-runtime <app.prx> [args...]`
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some(first) = args.first() else {
        eprintln!("Usage: php-rs-runtime <app.prx> [args...]");
        return ExitCode::from(2);
    };
    let path = Path::new(first);
    let bundle = match PrxBundle::open_prx(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Failed to open bundle '{}': {e}", path.display());
            return ExitCode::from(1);
        }
    };
    execute_bundle(&bundle, &args)
}

fn execute_bundle(bundle: &Arc<PrxBundle>, argv_os: &[OsString]) -> ExitCode {
    let registry = if bundle.extensions().is_empty() {
        php_engine::builtins::extensions::shared_registry()
    } else {
        let names: Vec<&str> = bundle.extensions().iter().map(String::as_str).collect();
        match ExtensionRegistry::select_builtins(&names) {
            Ok(reg) => Arc::new(reg),
            Err(e) => {
                eprintln!("PHP Fatal error: invalid bundle extension selection: {e}");
                return ExitCode::from(254);
            }
        }
    };

    let _request = php_engine::RequestGuard::begin();
    let mut vm = match php_engine::Vm::with_extensions("cli", registry) {
        Ok(vm) => vm,
        Err(e) => {
            eprintln!("PHP Fatal error: unable to initialize runtime VM: {e}");
            return ExitCode::from(254);
        }
    };
    for (k, v) in bundle.ini_defaults() {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm.argv = argv_os
        .iter()
        .map(|a| php_engine::zval::ZStr::from(a.to_string_lossy().as_ref()))
        .collect();
    ExitCode::from(vm.run_bundle(bundle) as u8)
}
