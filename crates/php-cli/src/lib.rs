//! The pieces of the `php-rs` front end that tests link against.

pub mod cli;
pub mod direct;
pub mod fpm;
pub mod mime_types;
pub mod server;
pub mod worker;

/// The VM every execution path starts from.
pub fn build_vm(ini: &[(String, String)]) -> php_engine::Vm {
    let mut vm = php_engine::Vm::new();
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
