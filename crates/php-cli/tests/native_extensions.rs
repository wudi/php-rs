use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
struct Fixture {
    directory: PathBuf,
    greeting: PathBuf,
    demo: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "php-rs-cli-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let greeting = directory.join("greeting.so");
        let demo = directory.join("demo.so");
        for (source, target) in [
            ("examples/native/greeting.c", &greeting),
            ("crates/php-engine/tests/native/fixture.c", &demo),
        ] {
            let mut cc = Command::new("cc");
            if source.ends_with("fixture.c") {
                cc.arg(format!(
                    "-DEVENT_FILE={:?}",
                    directory.join("events.txt").to_str().unwrap()
                ));
            }
            let output = cc
                .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-fPIC"])
                .arg(if cfg!(target_os = "macos") {
                    "-dynamiclib"
                } else {
                    "-shared"
                })
                .arg("-I")
                .arg(root.join("include"))
                .arg(root.join(source))
                .arg("-o")
                .arg(target)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Self {
            directory,
            greeting,
            demo,
        }
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_php-rs"))
            .env_remove("PHPRC")
            .env_remove("PHP_INI_SCAN_DIR")
            .args(args)
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
fn text(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
#[test]
fn cli_loads_native_declarations_before_script_and_startup_ini() {
    let f = Fixture::new();
    let extension = format!("extension={}", f.demo.display());
    assert_eq!(text(f.cli(&["-n","-d",&extension,"-d","native_demo.prefix=custom","-r",r#"echo NativeDemo\next(), ':', ini_get('native_demo.prefix'), ':', NativeDemo\config_length(), ':', (new ReflectionFunction('NativeDemo\\next'))->getExtensionName();"#])),"1:custom:6:native_demo");
    let modules = text(f.cli(&["-n", "-d", &extension, "-m"]));
    assert!(modules.lines().any(|line| line == "native_demo"));
    let info = text(f.cli(&["-n", "-d", &extension, "--ri", "native_demo"]));
    assert!(info.contains("native_demo"), "{info}");
    assert!(info.contains("native_demo.prefix"), "{info}");
    assert!(info.contains("0.1.0"), "{info}");
}

#[test]
fn composer_platform_inventory_includes_loaded_native_modules() {
    assert_eq!(
        text(Fixture::new().cli(&["-n", "-r", "echo 'direct';", "composer", "--version"])),
        "direct"
    );

    let f = Fixture::new();
    let extension = format!("extension={}", f.demo.display());
    let output = text(f.cli(&[
        "-n",
        "-d",
        &extension,
        "composer",
        "show",
        "--platform",
        "--format=json",
    ]));
    let packages: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert!(
        packages["platform"]
            .as_array()
            .unwrap()
            .iter()
            .any(|package| {
                package["name"] == "ext-native_demo" && package["version"] == "0.1.0"
            }),
        "{output}"
    );
}
#[test]
fn configuration_files_preserve_multiple_extension_entries_and_no_ini() {
    let f = Fixture::new();
    let ini = f.directory.join("php.ini");
    std::fs::write(
        &ini,
        format!(
            "extension=\"{}\"\nextension=\"{}\"\nnative_demo.prefix=file\n",
            f.greeting.display(),
            f.demo.display()
        ),
    )
    .unwrap();
    assert_eq!(text(f.cli(&["-c",ini.to_str().unwrap(),"-r",r#"echo NativeGreeting\greet('PHP'), ':', NativeDemo\next(), ':', ini_get('native_demo.prefix');"#])),"Hello, PHP:1:file");
    // Explicit -c is still loaded with -n (matching PHP CLI), while -n ignores PHPRC.
    assert_eq!(text(f.cli(&["-n","-c",ini.to_str().unwrap(),"-r",r#"echo (int) extension_loaded('native_greeting'), (int) extension_loaded('native_demo');"#])),"11");
    let no_ini_phprc = Command::new(env!("CARGO_BIN_EXE_php-rs"))
        .env("PHPRC", &ini)
        .env_remove("PHP_INI_SCAN_DIR")
        .args([
            "-n",
            "-r",
            r#"echo (int) extension_loaded('native_greeting'), (int) extension_loaded('native_demo');"#,
        ])
        .output()
        .unwrap();
    assert_eq!(text(no_ini_phprc), "00");
    let directory = format!("extension_dir={}", f.directory.display());
    assert_eq!(
        text(f.cli(&[
            "-n",
            "-d",
            &directory,
            "-d",
            "extension=greeting",
            "-r",
            r#"echo NativeGreeting\greet(name:'world');"#
        ])),
        "Hello, world"
    );
}
#[test]
fn reusable_worker_requests_share_module_process_state() {
    let f = Fixture::new();
    let source = f.directory.join("request.php");
    std::fs::write(
        &source,
        "<?php echo NativeDemo\\next(), ':', NativeDemo\\total(), '\\n';",
    )
    .unwrap();
    let extension = format!("extension={}", f.demo.display());
    let output = text(f.cli(&[
        "-n",
        "-d",
        &extension,
        "--workers",
        "1",
        "--run",
        source.to_str().unwrap(),
        source.to_str().unwrap(),
    ]));
    assert!(output.contains("1:1"), "{output}");
    assert!(output.contains("1:2"), "{output}");
}
#[test]
fn ini_scan_directories_load_before_worker_vm_construction() {
    let f = Fixture::new();
    let scan = f.directory.join("conf.d");
    std::fs::create_dir(&scan).unwrap();
    std::fs::write(
        scan.join("10-greeting.ini"),
        format!("extension=\"{}\"\n", f.greeting.display()),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_php-rs"))
        .env_remove("PHPRC")
        .env("PHP_INI_SCAN_DIR", &scan)
        .args(["-r", r#"echo NativeGreeting\greet();"#])
        .output()
        .unwrap();
    assert_eq!(text(output), "Hello, world");
}

#[cfg(not(feature = "ext-readline"))]
#[test]
fn interactive_shell_requires_the_compiled_readline_extension() {
    let output = Command::new(env!("CARGO_BIN_EXE_php-rs"))
        .args(["-n", "-a"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    assert_eq!(
        output.stdout,
        b"Interactive shell (-a) requires the readline extension.\n"
    );
}

#[test]
fn inventory_modes_run_request_hooks_and_version_only_runs_process_hooks() {
    let f = Fixture::new();
    let extension = format!("extension={}", f.demo.display());
    let events = f.directory.join("events.txt");
    for mode in ["-m", "-i"] {
        std::fs::write(&events, "").unwrap();
        let output = text(f.cli(&["-n", "-d", &extension, mode]));
        assert!(output.contains("native_demo"));
        assert_eq!(
            std::fs::read_to_string(&events).unwrap(),
            "process init\nrequest init\nrequest shutdown\npost shutdown\nrequest free\nprocess free\n"
        );
    }
    std::fs::write(&events, "").unwrap();
    let missing = f.cli(&["-n", "-d", &extension, "--ri", "missing_native_module"]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        missing.stdout,
        b"Extension 'missing_native_module' not present.\n"
    );
    assert!(missing.stderr.is_empty());
    assert_eq!(
        std::fs::read_to_string(&events).unwrap(),
        "process init\nrequest init\nrequest shutdown\npost shutdown\nrequest free\nprocess free\n"
    );
    std::fs::write(&events, "").unwrap();
    text(f.cli(&["-n", "-d", &extension, "-v"]));
    assert_eq!(
        std::fs::read_to_string(&events).unwrap(),
        "process init\nprocess free\n"
    );
}

#[test]
fn lint_parse_errors_and_shell_run_native_request_hooks() {
    let f = Fixture::new();
    let extension = format!("extension={}", f.demo.display());
    let valid = f.directory.join("valid.php");
    let invalid = f.directory.join("invalid.php");
    std::fs::write(&valid, "<?php echo 'NEVER';").unwrap();
    std::fs::write(&invalid, "<?php function (").unwrap();
    let events = f.directory.join("events.txt");
    let mut cases = vec![
        (vec!["-l", valid.to_str().unwrap()], 0),
        (vec!["-l", invalid.to_str().unwrap()], 255),
        (vec!["-r", "function ("], 255),
    ];
    if cfg!(feature = "ext-readline") {
        cases.push((vec!["-a"], 0));
    }
    for (args, status) in cases {
        std::fs::write(&events, "").unwrap();
        let mut options = vec!["-n", "-d", &extension];
        options.extend(args);
        let output = f.cli(&options);
        assert_eq!(
            output.status.code(),
            Some(status),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(&events).unwrap(),
            "process init\nrequest init\nrequest shutdown\npost shutdown\nrequest free\nprocess free\n"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("NEVER"));
    }
}

#[test]
fn cli_request_guard_breaks_native_cycles_even_with_gc_disabled() {
    let f = Fixture::new();
    let extension = format!("extension={}", f.demo.display());
    assert_eq!(
        text(f.cli(&[
            "-n",
            "-d",
            &extension,
            "-r",
            r"gc_disable(); $o = new NativeDemo\Counter(4); $o->link($o); unset($o);"
        ])),
        ""
    );
    assert_eq!(
        std::fs::read_to_string(f.directory.join("events.txt")).unwrap(),
        "process init\nrequest init\nrequest shutdown\npost shutdown\nresource free\nrequest free\nprocess free\n"
    );
}
