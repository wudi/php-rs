//! The pieces of the `php-rs` front end that tests link against.

pub mod cli;
pub mod direct;
pub mod fpm;
pub mod mime_types;
pub mod native;
pub mod server;
pub mod worker;

// Selected once by the CLI, shared read-only by worker VMs.
static INI_FILES: std::sync::OnceLock<(Option<std::path::PathBuf>, Vec<std::path::PathBuf>)> =
    std::sync::OnceLock::new();

pub fn configure_ini(seq: &[(char, Option<String>)]) {
    use std::path::PathBuf;
    let mut loaded = None;
    let mut scanned = Vec::new();
    if !seq.iter().any(|(c, _)| *c == 'n') {
        let requested = seq
            .iter()
            .rev()
            .find(|(c, _)| *c == 'c')
            .and_then(|(_, v)| v.clone())
            .or_else(|| std::env::var("PHPRC").ok());
        if let Some(path) = requested {
            let mut path = PathBuf::from(path);
            if path.is_dir() {
                path.push("php.ini");
            }
            loaded = path.canonicalize().ok().filter(|p| p.is_file());
        }
        if let Some(dirs) = std::env::var_os("PHP_INI_SCAN_DIR") {
            for dir in std::env::split_paths(&dirs).filter(|d| !d.as_os_str().is_empty()) {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    let mut paths: Vec<_> = entries
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|p| p.extension().is_some_and(|s| s == "ini") && p.is_file())
                        .collect();
                    paths.sort();
                    scanned.extend(paths);
                }
            }
        }
    }
    let _ = INI_FILES.set((loaded, scanned));
}

pub(crate) fn load_ini(vm: &mut php_engine::Vm) {
    use php_engine::{
        array::Key,
        zval::{ZStr, Zval},
    };
    let Some((loaded, scanned)) = INI_FILES.get() else {
        return;
    };
    for path in loaded.iter().chain(scanned) {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let name = path.to_string_lossy();
        if let Some(entries) = php_engine::builtins::ini::parse(vm, &bytes, false, 0, Some(&name)) {
            for (key, value) in entries.iter() {
                if let (Key::Str(k), Zval::Str(v)) = (key, value) {
                    php_engine::builtins::errfuncs::startup_ini_parsed(
                        vm,
                        &k.to_string_lossy(),
                        &v.to_string_lossy(),
                    );
                }
            }
        }
    }
    vm.ini_loaded_file = loaded
        .as_ref()
        .map(|p| ZStr::from(p.to_string_lossy().as_ref()));
    if !scanned.is_empty() {
        let names: Vec<_> = scanned.iter().map(|p| p.to_string_lossy()).collect();
        vm.ini_scanned_files = Some(ZStr::from(format!("{}\n", names.join(",\n"))));
    }
}

/// The VM every execution path starts from.
pub fn build_vm(ini: &[(String, String)]) -> php_engine::Vm {
    let mut vm = php_engine::Vm::with_extensions("cli", native::registry())
        .expect("validated startup extension registry");
    load_ini(&mut vm);
    // Zend applies ini values in registration order, not in `-d` order:
    // max_memory_limit is registered just before memory_limit and caps it,
    // and the mbstring handlers run before internal_encoding
    let rank = |k: &str| match k.trim() {
        "max_memory_limit" => 0,
        // core's handlers run before mbstring's, so error_reporting is
        // already in effect when they warn
        "error_reporting" => 1,
        "mbstring.detect_order" | "mbstring.http_input" | "mbstring.http_output" => 2,
        "mbstring.internal_encoding" => 4,
        _ => 3,
    };
    let mut ordered: Vec<&(String, String)> = ini.iter().collect();
    // ext/session's handlers run in registration order, which decides the
    // order of its deprecations
    ordered.sort_by_key(|(k, _)| {
        (
            rank(k),
            php_engine::builtins::session::ini_rank(k.trim()).unwrap_or(0),
        )
    });
    for (k, v) in ordered {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm
}
