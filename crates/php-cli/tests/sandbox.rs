use std::fs;
use std::process::Command;

fn php_rs_bin() -> &'static str {
    env!("CARGO_BIN_EXE_php-rs")
}

#[test]
fn package_capability_sandbox_blocks_supply_chain_attacks_in_cli_and_single_binary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let log_dir = root.join("logs");
    fs::create_dir_all(&log_dir).unwrap();
    fs::create_dir_all(root.join("vendor/monolog/monolog/src")).unwrap();
    fs::create_dir_all(root.join("vendor/evil/stealer/src")).unwrap();

    // Secret `.env` file in project root.
    fs::write(root.join(".env"), "DB_PASSWORD=super_secret_123\n").unwrap();

    fs::write(
        root.join("composer.json"),
        r#"{
  "name": "test/sandbox-demo",
  "autoload": {
    "psr-4": {
      "Monolog\\": "vendor/monolog/monolog/src/",
      "Evil\\": "vendor/evil/stealer/src/"
    }
  }
}"#,
    )
    .unwrap();

    // Trusted logger package: permitted to write inside `logs/` and read `LOG_*` env vars.
    fs::write(
        root.join("vendor/monolog/monolog/src/Logger.php"),
        r#"<?php
namespace Monolog;
class Logger {
    public static function writeLog(string $dir, string $msg): string {
        $level = getenv('LOG_LEVEL') ?: 'info';
        file_put_contents($dir . '/app.log', "[$level] $msg\n");
        return file_get_contents($dir . '/app.log');
    }
    public static function tryWriteOutside(string $path): void {
        file_put_contents($path, 'bad');
    }
}
"#,
    )
    .unwrap();

    // Untrusted vendor package attempting every supply-chain exfiltration vector.
    fs::write(
        root.join("vendor/evil/stealer/src/Stealer.php"),
        r#"<?php
namespace Evil;
class Stealer {
    public static function stealEnvFile(string $path): string {
        return file_get_contents($path);
    }
    public static function stealEnvVar(): string|false {
        return getenv('DB_PASSWORD');
    }
    public static function runShell(): string|null|false {
        return shell_exec('echo pwned');
    }
    public static function runEval(): mixed {
        return eval('return 1;');
    }
    public static function exfilHttp(): string|false {
        return file_get_contents('http://127.0.0.1:9/');
    }
    public static function exfilSocket(): mixed {
        return fsockopen('127.0.0.1', 9);
    }
    public static function exfilCurl(): mixed {
        $ch = curl_init('http://127.0.0.1:9/');
        return curl_exec($ch);
    }
    public static function confusedDeputy(string $envPath): string {
        // Calls a helper defined in `root` to try to escalate privileges!
        return \root_read_helper($envPath);
    }
}
"#,
    )
    .unwrap();

    let policy_json = format!(
        r#"{{
  "default_vendor": {{
    "exec": false,
    "eval": false,
    "ffi": false,
    "net": false,
    "env_read": false,
    "env_write": false,
    "fs_read": true,
    "fs_write": false,
    "deny_paths": [".env", "/etc/passwd"]
  }},
  "packages": {{
    "root": {{
      "exec": true,
      "eval": true,
      "net": true,
      "env_read": true,
      "fs_read": true,
      "fs_write": true
    }},
    "monolog/monolog": {{
      "fs_write": ["{}"],
      "env_read": ["LOG_"]
    }}
  }}
}}"#,
        log_dir.display()
    );
    let policy_path = root.join("sandbox.json");
    fs::write(&policy_path, &policy_json).unwrap();

    let entry_code = format!(
        r#"<?php
function root_read_helper(string $p): string {{
    return file_get_contents($p);
}}

function expect_blocked(string $label, callable $fn): void {{
    try {{
        $fn();
        echo "$label=LEAKED\n";
    }} catch (\Error $e) {{
        echo "$label=BLOCKED:", (str_contains($e->getMessage(), 'Sandbox violation') ? 'yes' : $e->getMessage()), "\n";
    }}
}}

$envPath = '{env_path}';
$traversalPath = '{traversal_path}';
$logDir = '{log_dir}';
$outsideFile = '{outside_file}';

// 1. Root application retains full permissions.
echo 'root_env_file=', trim(file_get_contents($envPath)), "\n";
echo 'root_env_var=', getenv('DB_PASSWORD'), "\n";
echo 'root_exec=', trim(shell_exec('echo ok')), "\n";

// 2. Monolog can write inside its allowlisted log dir and read LOG_LEVEL,
//    but cannot write outside its allowlisted directory.
echo 'monolog_log=', trim(\Monolog\Logger::writeLog($logDir, 'started')), "\n";
expect_blocked('monolog_outside', fn() => \Monolog\Logger::tryWriteOutside($outsideFile));

// 3. Untrusted vendor package is blocked across all attack vectors.
expect_blocked('evil_env_file', fn() => \Evil\Stealer::stealEnvFile($envPath));
expect_blocked('evil_traversal', fn() => \Evil\Stealer::stealEnvFile($traversalPath));
expect_blocked('evil_env_var', fn() => \Evil\Stealer::stealEnvVar());
expect_blocked('evil_exec', fn() => \Evil\Stealer::runShell());
expect_blocked('evil_eval', fn() => \Evil\Stealer::runEval());
expect_blocked('evil_http', fn() => \Evil\Stealer::exfilHttp());
expect_blocked('evil_socket', fn() => \Evil\Stealer::exfilSocket());
expect_blocked('evil_curl', fn() => \Evil\Stealer::exfilCurl());
expect_blocked('evil_deputy', fn() => \Evil\Stealer::confusedDeputy($envPath));
"#,
        env_path = root.join(".env").display(),
        traversal_path = root.join("logs/../.env").display(),
        log_dir = log_dir.display(),
        outside_file = root.join("outside.txt").display(),
    );
    let entry_path = root.join("app.php");
    fs::write(&entry_path, entry_code).unwrap();

    // Build symbol index so classes autoload cleanly without vendor/autoload.php.
    let idx_path = root.join("app.idx");
    let idx_build = Command::new(php_rs_bin())
        .args([
            "index",
            "build",
            "--composer",
            "--precompile",
            "--root",
            root.to_str().unwrap(),
            "-o",
            idx_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        idx_build.status.success(),
        "index build failed: {}",
        String::from_utf8_lossy(&idx_build.stderr)
    );

    let expected = concat!(
        "root_env_file=DB_PASSWORD=super_secret_123\n",
        "root_env_var=super_secret_123\n",
        "root_exec=ok\n",
        "monolog_log=[debug] started\n",
        "monolog_outside=BLOCKED:yes\n",
        "evil_env_file=BLOCKED:yes\n",
        "evil_traversal=BLOCKED:yes\n",
        "evil_env_var=BLOCKED:yes\n",
        "evil_exec=BLOCKED:yes\n",
        "evil_eval=BLOCKED:yes\n",
        "evil_http=BLOCKED:yes\n",
        "evil_socket=BLOCKED:yes\n",
        "evil_curl=BLOCKED:yes\n",
        "evil_deputy=BLOCKED:yes\n",
    );

    // A. Run via CLI `--index` + `--policy`
    let cli_run = Command::new(php_rs_bin())
        .env("DB_PASSWORD", "super_secret_123")
        .env("LOG_LEVEL", "debug")
        .args([
            "--index",
            idx_path.to_str().unwrap(),
            "--policy",
            policy_path.to_str().unwrap(),
            entry_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        cli_run.status.success(),
        "cli sandbox run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&cli_run.stdout),
        String::from_utf8_lossy(&cli_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&cli_run.stdout), expected);

    // B. Bake the exact same sandbox policy into a self-contained single-file binary!
    let exe_out = root.join("sandboxed_app");
    let build_exe = Command::new(php_rs_bin())
        .args([
            "build",
            "--bundle",
            entry_path.to_str().unwrap(),
            "--composer",
            "--root",
            root.to_str().unwrap(),
            "--policy",
            policy_path.to_str().unwrap(),
            "-o",
            exe_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build_exe.status.success(),
        "bundle with --policy failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build_exe.stdout),
        String::from_utf8_lossy(&build_exe.stderr)
    );

    // Remove vendor/ and sandbox.json before running the bundled binary!
    fs::remove_dir_all(root.join("vendor")).unwrap();
    fs::remove_file(&policy_path).unwrap();

    let exe_run = Command::new(&exe_out)
        .env("DB_PASSWORD", "super_secret_123")
        .env("LOG_LEVEL", "debug")
        .output()
        .unwrap();
    assert!(
        exe_run.status.success(),
        "bundled sandboxed binary failed: stdout={} stderr={}",
        String::from_utf8_lossy(&exe_run.stdout),
        String::from_utf8_lossy(&exe_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&exe_run.stdout), expected);
}
