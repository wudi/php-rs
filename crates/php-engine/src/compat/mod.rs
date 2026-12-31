//! Reference observations from PHP 8.5.14-dev (50207d1f5ad) under -n.
//! Keep complete inputs and expected bytes in Rust. Only the absolute main
//! script path in diagnostics is replaced with the virtual name /case.php.

use crate::{RequestGuard, Vm, vm::output::Out};

// Test the behavior of the library actually loaded by this process. The
// reference constant tables describe the system that generated them.
fn library_version(name: &str) -> (u32, u32) {
    let version = crate::builtins::phpinfo::platform_library_versions()
        .into_iter()
        .find_map(|(key, value)| (key == name).then_some(value))
        .unwrap_or_else(|| panic!("missing library {name}"));
    let mut parts = version.split('.');
    (
        parts.next().unwrap().parse().unwrap(),
        parts.next().unwrap().parse().unwrap(),
    )
}

// The Debian reference and Ubuntu release images use libxml 2.9 and
// 2.15 respectively. Both are calibrated with the pinned PHP CLI.
#[cfg(any(feature = "ext-dom", feature = "ext-xml"))]
fn libxml_2_15() -> bool {
    library_version("lib-libxml") >= (2, 15)
}

fn run(source: &str, filename: &str) -> (Vec<u8>, i32) {
    let _request = RequestGuard::begin();
    crate::mem::reset_request();
    // The reference CLI runs without optional PECL modules. In particular,
    // parallel allocates an object at startup and changes every object ID.
    use crate::builtins::extensions::{ExtensionRegistry, shared_registry};
    use std::sync::{Arc, LazyLock};
    static MODULES: LazyLock<Arc<ExtensionRegistry>> = LazyLock::new(|| {
        let registry = shared_registry();
        let names: Vec<_> = registry
            .definitions()
            .iter()
            .map(|d| d.name)
            .filter(|name| {
                !matches!(
                    *name,
                    "parallel"
                        | "xdebug"
                        | "pcov"
                        | "redis"
                        | "mongodb"
                        | "ev"
                        | "imap"
                        | "yaml"
                        | "sqlsrv"
                        | "pdo_sqlsrv"
                        | "memcached"
                        | "igbinary"
                        | "msgpack"
                )
            })
            .collect();
        Arc::new(ExtensionRegistry::select_builtins(&names).unwrap())
    });
    let mut vm = Vm::with_extensions("cli", MODULES.clone()).unwrap();
    Vm::capture_stderr();
    vm.out = std::io::BufWriter::with_capacity(0, Out::Merged);
    crate::builtins::errfuncs::startup_ini_finish(&mut vm);
    let status = vm.run_test_main(source.as_bytes(), filename.as_bytes());
    (vm.take_output(), i32::from(status as u8))
}

#[track_caller]
fn assert_php(source: &str, expected: &[u8], status: i32) {
    assert_named_php("/case.php", source, expected, status);
}

#[track_caller]
fn assert_named_php(filename: &str, source: &str, expected: &[u8], status: i32) {
    // Debug VM frames can overflow libtest's small default stack during
    // nested callbacks. Keep the VM and the request guard on the same thread.
    let (actual, code) = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn_scoped(scope, || run(source, filename))
            .expect("start test request")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    });
    assert_eq!(
        code,
        status,
        "exit status; output: {}",
        actual.escape_ascii()
    );
    if actual != expected {
        let at = actual
            .iter()
            .zip(expected)
            .take_while(|(a, b)| a == b)
            .count();
        let context = |bytes: &[u8]| {
            bytes[at.saturating_sub(48)..bytes.len().min(at + 96)]
                .escape_ascii()
                .to_string()
        };
        panic!(
            "output differs at byte {at}\nexpected: {}\n  actual: {}",
            context(expected),
            context(&actual)
        );
    }
}

#[test]
fn diagnostic_order_and_shutdown() {
    assert_php(
        r#"<?php
echo "first\0";
error_log("second");
register_shutdown_function(fn() => print("last\n"));
exit(23);
"#,
        b"first\0second\nlast\n",
        23,
    );
}

#[test]
fn declarations_are_request_local() {
    for _ in 0..2 {
        assert_php("<?php class Local {} echo Local::class;", b"Local", 0);
    }
}

mod arrays;
mod attributes;
mod basics;
mod bcmath;
mod calendar;
mod call;
mod callbacks;
mod classes;
mod closures;
mod constants;
mod control_flow;
mod datetime;
mod declare;
mod destructor;
mod diagnostics;
mod dom;
mod enums;
mod exceptions;
mod ext_pgsql;
mod ffi;
mod fibers;
mod fileinfo;
mod functions;
mod gc;
mod gd;
mod general_functions;
mod generators;
mod gmp;
mod hash;
mod iconv;
mod ini;
mod integration;
mod interpreter;
mod intl;
mod json;
mod lang;
mod lazy_objects;
mod ldap;
mod libxml;
mod math;
mod mbstring;
mod obj;
mod oop;
mod openssl;
mod operators;
mod output;
mod parser;
mod pcre;
mod pdo;
mod php_src_lang;
mod random;
mod reflection;
mod serialize;
pub(crate) mod shared;
mod soap;
mod sockets;
mod sodium;
mod spl;
mod statements;
mod streams;
mod strings;
mod tidy;
mod tokenizer;
mod uri;
mod vars;
mod weakmap;
mod xml;
mod xmlreader;
mod xsl;
mod zlib;
