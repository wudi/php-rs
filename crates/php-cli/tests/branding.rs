use php_engine::builtins::constants::PHP_VERSION;
use std::process::Command;

const CLI: &str = env!("CARGO_BIN_EXE_php-rs");

fn stdout(binary: &str, args: &[&str]) -> String {
    let output = Command::new(binary).args(args).output().unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert!(output.stderr.is_empty(), "{:?}", output);
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn version_banners_identify_php_rs_and_its_build() {
    for (binary, sapi) in [(CLI, "cli"), (env!("CARGO_BIN_EXE_php-fpm"), "fpm-fcgi")] {
        let output = stdout(binary, &["-v"]);
        let version = env!("CARGO_PKG_VERSION");
        assert!(output.starts_with(&format!("php-rs {version} ({sapi})\n")));
        assert!(output.contains(&format!("PHP compatibility target {PHP_VERSION}\n")));
        for (label, value) in [
            ("Rust compiler", env!("PHPRS_RUSTC_VERSION")),
            ("Build time", env!("PHPRS_BUILD_TIME")),
            ("Git commit", env!("PHPRS_GIT_COMMIT")),
        ] {
            assert!(!value.is_empty());
            assert!(output.contains(&format!("{label} {value}\n")), "{output}");
        }
        assert!(!output.contains("Zend"), "{output}");
    }
}

#[test]
fn info_and_ffi_present_php_rs_without_changing_php_version_apis() {
    let version = env!("CARGO_PKG_VERSION");
    let info = stdout(
        CLI,
        &[
            "-n",
            "-r",
            "phpinfo(INFO_GENERAL | INFO_LICENSE | INFO_CREDITS);",
        ],
    );
    assert!(info.contains(&format!("php-rs Version => {version}\n")));
    assert!(info.contains(&format!("PHP Version => {PHP_VERSION}\n")));
    assert!(info.contains("MIT License"));
    assert!(info.contains("PHP Credits"));
    assert!(!info.contains("Zend"), "{info}");

    let output = stdout(
        CLI,
        &[
            "-n",
            "-r",
            r#"echo phpversion(), "\n", zend_version(), "\n";
               echo FFI::cdef("const char *get_zend_version(void);")->get_zend_version();"#,
        ],
    );
    assert_eq!(
        output,
        format!("{PHP_VERSION}\n4.5.14-dev\nphp-rs {version}\n")
    );
}

#[test]
fn opcache_uses_one_product_name_across_module_and_function_lookups() {
    let modules = stdout(CLI, &["-n", "-m"]);
    assert_eq!(modules.lines().filter(|line| *line == "Opcache").count(), 2);
    let info = stdout(CLI, &["-n", "--ri", "opcache"]);
    assert!(info.lines().any(|line| line == "Opcache"), "{info}");
    assert!(info.contains("opcache.enable =>"), "{info}");
    let output = stdout(
        CLI,
        &[
            "-n",
            "-r",
            r#"
            echo (new ReflectionExtension("OPCACHE"))->getName(), "\n";
            echo (new ReflectionFunction("opcache_reset"))->getExtensionName(), "\n";
            echo opcache_get_configuration()["version"]["opcache_product_name"], "\n";
            var_dump(extension_loaded("Opcache"), isset(ini_get_all("opcache")["opcache.enable"]));
            "#,
        ],
    );
    assert_eq!(
        output,
        "Opcache\nOpcache\nOpcache\nbool(true)\nbool(true)\n"
    );
}
