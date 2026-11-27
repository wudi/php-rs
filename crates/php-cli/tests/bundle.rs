use std::fs;
use std::process::Command;

fn php_rs_bin() -> &'static str {
    env!("CARGO_BIN_EXE_php-rs")
}

#[test]
fn single_file_executable_and_standalone_prx_run_without_sources() {
    let build_dir = tempfile::tempdir().unwrap();
    let root = build_dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("helpers")).unwrap();
    fs::create_dir_all(root.join("config")).unwrap();

    fs::write(
        root.join("composer.json"),
        r#"{
  "name": "test/single-bin",
  "autoload": {
    "psr-4": { "App\\": "src/" },
    "files": ["helpers/math.php", "helpers/boot.php"]
  }
}"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Base.php"),
        "<?php\nnamespace App;\nabstract class Base { public function tag(): string { return 'base'; } }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/Worker.php"),
        "<?php\nnamespace App;\nclass Worker extends Base { public function run(int $n): int { return $n * 2; } }\n",
    )
    .unwrap();
    fs::write(
        root.join("helpers/math.php"),
        "<?php\nnamespace App;\nconst BONUS = 7;\nfunction add_bonus(int $x): int { return $x + BONUS; }\n",
    )
    .unwrap();
    fs::write(
        root.join("helpers/boot.php"),
        "<?php\n$GLOBALS['EAGER_BOOT'] = 'ok';\n",
    )
    .unwrap();
    fs::write(
        root.join("config/app.json"),
        r#"{"title":"single-file-php"}"#,
    )
    .unwrap();
    fs::write(
        root.join("config/extra.php"),
        "<?php\nreturn 'from-prx-require';\n",
    )
    .unwrap();

    fs::write(
        root.join("entry.php"),
        r#"<?php
$w = new \App\Worker();
$cfg = json_decode(file_get_contents(__DIR__ . '/config/app.json'), true);
$req = require __DIR__ . '/config/extra.php';
$dir = scandir(__DIR__ . '/config');
echo $cfg['title'], '|', $w->tag(), '|', \App\add_bonus($w->run(5)), '|', $req, '|', $GLOBALS['EAGER_BOOT'], "\n";
echo 'dir=', implode(',', $dir), '|file=', __FILE__, "\n";
echo 'ext_json=', (extension_loaded('json') ? '1' : '0'), '|ext_gd=', (extension_loaded('gd') ? '1' : '0'), "\n";
echo 'argv=', implode(' ', array_slice($argv, 1)), "\n";
"#,
    )
    .unwrap();

    // Place output artifacts in a completely separate directory so we can delete the entire source tree!
    let deploy_dir = tempfile::tempdir().unwrap();
    let prx_out = deploy_dir.path().join("myapp.prx");
    let exe_out = deploy_dir.path().join("myapp");

    // 1. Build standalone .prx archive with `--ext` selection
    let build_prx = Command::new(php_rs_bin())
        .args([
            "build",
            "--bundle",
            root.join("entry.php").to_str().unwrap(),
            "--prx-only",
            "--composer",
            "--root",
            root.to_str().unwrap(),
            "--asset",
            root.join("config").to_str().unwrap(),
            "--ext",
            "Core,standard,json,pcre",
            "-o",
            prx_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build_prx.status.success(),
        "build --prx-only failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build_prx.stdout),
        String::from_utf8_lossy(&build_prx.stderr)
    );

    // 2. Build self-contained single-file native executable
    let build_exe = Command::new(php_rs_bin())
        .args([
            "build",
            "--bundle",
            root.join("entry.php").to_str().unwrap(),
            "--composer",
            "--root",
            root.to_str().unwrap(),
            "--asset",
            root.join("config").to_str().unwrap(),
            "--ext",
            "Core,standard,json,pcre",
            "-o",
            exe_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build_exe.status.success(),
        "build --bundle failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build_exe.stdout),
        String::from_utf8_lossy(&build_exe.stderr)
    );

    // Delete the ENTIRE source directory before executing either artifact!
    drop(build_dir);

    let expected = concat!(
        "single-file-php|base|17|from-prx-require|ok\n",
        "dir=app.json,extra.php|file=prx://app/entry.php\n",
        "ext_json=1|ext_gd=0\n",
        "argv=--help -v hello\n"
    );

    // 3. Run standalone .prx via `php-rs run`
    let run_prx = Command::new(php_rs_bin())
        .args(["run", prx_out.to_str().unwrap(), "--help", "-v", "hello"])
        .output()
        .unwrap();
    assert!(
        run_prx.status.success(),
        "php-rs run .prx failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run_prx.stdout),
        String::from_utf8_lossy(&run_prx.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_prx.stdout), expected);

    // 4. Execute the self-contained native binary directly!
    // Notice `--help` and `-v` must pass straight through to PHP's `$argv`, NOT php-rs's clap!
    let run_exe = Command::new(&exe_out)
        .args(["--help", "-v", "hello"])
        .output()
        .unwrap();
    assert!(
        run_exe.status.success(),
        "single-file binary failed: status={:?} stdout={} stderr={}",
        run_exe.status,
        String::from_utf8_lossy(&run_exe.stdout),
        String::from_utf8_lossy(&run_exe.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_exe.stdout), expected);

    // 5. Inspect via `php-rs bundle info`
    let info = Command::new(php_rs_bin())
        .args(["bundle", "info", exe_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(info.status.success());
    let info_out = String::from_utf8_lossy(&info.stdout);
    assert!(
        info_out.contains("single-file executable"),
        "info:\n{info_out}"
    );
    assert!(
        info_out.contains("Core, standard, json, pcre"),
        "info:\n{info_out}"
    );
    assert!(info_out.contains("Assets:        2"), "info:\n{info_out}");
}

#[test]
fn minimal_runtime_stub_executes_single_file_binary_when_built() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let runtime_bin = workspace_root.join("target/runtime/php-rs-runtime");
    if !runtime_bin.is_file() {
        return;
    }

    let src_dir = tempfile::tempdir().unwrap();
    let root = src_dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/Greeter.php"),
        "<?php\nnamespace Mini;\nclass Greeter { public static function hi(string $w): string { return 'mini:' . strtoupper($w); } }\n",
    )
    .unwrap();
    fs::write(
        root.join("entry.php"),
        "<?php\necho \\Mini\\Greeter::hi($argv[1] ?? 'world'), '|ext_gd=', (extension_loaded('gd') ? '1' : '0'), \"\\n\";\n",
    )
    .unwrap();

    let deploy = tempfile::tempdir().unwrap();
    let out_bin = deploy.path().join("mini_app");
    let build = Command::new(php_rs_bin())
        .args([
            "build",
            "--bundle",
            root.join("entry.php").to_str().unwrap(),
            "--minimal",
            "--scan",
            root.join("src").to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--ext",
            "Core,standard,json,pcre",
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build --minimal failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    drop(src_dir);

    let run = Command::new(&out_bin).arg("rust").output().unwrap();
    assert!(
        run.status.success(),
        "minimal binary failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "mini:RUST|ext_gd=0\n");
}
