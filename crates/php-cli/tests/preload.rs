//! Integration tests for Super Preload (`--preload` / `PHPRS_PRELOAD`).
//!
//! Verifies:
//! 1. Full class hierarchy (builtin + user inheritance, interfaces, traits,
//!    class aliases, backed enums, typed defaults, class constants, functions,
//!    global constants, `require_once` skip).
//! 2. Strict per-request mutable state isolation across multi-worker requests:
//!    - Static properties (including parent/child shared static cell topology)
//!    - Function & inherited method `static` variables
//!    - `PropInfo::default` restoration after `init_class_defaults` `.take()`
//!    - `OpArray::fn_cache` reset when preloaded code calls request-local functions
//!    - Member cache reset when a later request reuses a ClassId
//!    - Backed enum cases created fresh per request
//! 3. Seamless composition with `.phprs-idx` binary symbol indexes and Cranelift JIT.
//! 4. Clean error reporting on failing preload scripts.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[test]
fn super_preload_member_targets_follow_reused_class_ids() {
    let dir = tempfile::tempdir().unwrap();
    let preload = write_file(
        dir.path(),
        "preload.php",
        "<?php function dispatch($receiver) { return $receiver->value(); }
         function property($receiver) { return $receiver->label; }
         function update_label($receiver, $label) { $receiver->label = $label; }
         function increment_counter($receiver) { return $receiver->counter++; }
         function named_label() { return Receiver::LABEL; }
         function enum_label() { return Choice::Ready; }
         class ConstantReader {
             public static function constant_value() { return static::LABEL; }
         }",
    );
    // Each request declares the same class in the same arena position, with
    // different code and method statics. The method, property, constant, and
    // enum singleton change table position.
    let first = write_file(
        dir.path(),
        "first.php",
        r#"<?php
class Receiver extends ConstantReader {
    public const LABEL = 'alpha';
    public $label = 'alpha';
    public int $counter = 10;
    public function value() { static $n = 0; return 'first:' . ++$n; }
}
enum Choice: string { case Ready = 'alpha'; }
$receiver = new Receiver();
echo dispatch($receiver), ' ', dispatch($receiver), "\n";
echo property($receiver), ' ', property($receiver), "\n";
update_label($receiver, 'one');
update_label($receiver, 'two');
echo property($receiver), "\n";
echo increment_counter($receiver), ' ', increment_counter($receiver), "\n";
echo Receiver::constant_value(), ' ', Receiver::constant_value(), "\n";
echo named_label(), ' ', named_label(), "\n";
echo enum_label()->value, ' ', enum_label()->value, "\n";
"#,
    );
    let second = write_file(
        dir.path(),
        "second.php",
        &fs::read_to_string(&first)
            .unwrap()
            .replace(
                "class Receiver extends ConstantReader {",
                "class Receiver extends ConstantReader { public const OTHER = 'wrong'; public $other = 'wrong'; public function other() { return 'wrong'; }",
            )
            .replace(
                "enum Choice: string { case Ready = 'alpha'; }",
                "enum Choice: string { case Other = 'wrong'; case Ready = 'alpha'; }\n$other = Choice::Other;",
            )
            .replace("first:", "second:")
            .replace("'alpha'", "'beta'")
            .replace("$counter = 10", "$counter = 30"),
    );
    let output = Command::new(php_rs_bin())
        .args(["-n", "--no-jit", "--preload"])
        .arg(preload)
        .args(["--workers", "1", "--run"])
        .args([first, second])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"first:1 first:2\nalpha alpha\ntwo\n10 11\nalpha alpha\nalpha alpha\nalpha alpha\nsecond:1 second:2\nbeta beta\ntwo\n30 31\nbeta beta\nbeta beta\nbeta beta\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn super_preload_nested_static_functions_stay_request_local() {
    let dir = tempfile::tempdir().unwrap();
    let preload = write_file(
        dir.path(),
        "nested-preload.php",
        r#"<?php
function preload_outer() {
    function request_nested_counter() {
        static $value = 0;
        return ++$value;
    }
}
function preload_factory() {
    return function () { static $value = 0; return ++$value; };
}
"#,
    );
    let request = write_file(
        dir.path(),
        "nested-request.php",
        r#"<?php
preload_outer();
$closure = preload_factory();
echo request_nested_counter(), ':', request_nested_counter(), ':',
    $closure(), ':', $closure(), "\n";
"#,
    );
    // Exercise the binary built for this test, including debug regression runs.
    let output = Command::new(env!("CARGO_BIN_EXE_php-rs"))
        .arg("--preload")
        .arg(preload)
        .args(["--workers", "1", "--run"])
        .arg(&request)
        .arg(&request)
        .arg(&request)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1:2:1:2\n1:2:1:2\n1:2:1:2\n");
    assert!(output.stderr.is_empty(), "{output:?}");
}

fn php_rs_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_php-rs"))
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "phprs_preload_test_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_file(dir: &Path, rel: &str, content: &str) -> PathBuf {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, content).unwrap();
    p
}

#[test]
fn super_preload_worker_isolation_and_rich_semantics() {
    let dir = temp_dir("isolation");

    write_file(
        &dir,
        "lib.php",
        r#"<?php
interface Greeter {
    public function greet(): string;
}

trait PrefixTrait {
    public function prefix(): string {
        return 'PRE';
    }
}

enum Color: string {
    case Red = 'red';
    case Blue = 'blue';
}

class CustomEx extends RuntimeException {}

class BaseCounter implements Greeter {
    use PrefixTrait;

    public const VERSION = '1.2.3';
    public const LAZY_VAL = 20 + 22;
    public static int $shared = 10;
    public int $instDefault = 77;
    public string $label = 'base';

    public function greet(): string {
        return $this->prefix() . ':' . $this->label . ':' . $this->instDefault;
    }

    public static function methodStatic(): int {
        static $m = 0;
        $m++;
        return $m;
    }
}

class ChildCounter extends BaseCounter {
    public static int $own = 100;
    public array $items = [1, 2, 3];
}

class_alias(ChildCounter::class, 'AliasedCounter');

const APP_TAG = 'super-preload';
const APP_LIST = [10, 20, 30];

function preloaded_counter(): int {
    static $n = 0;
    $n++;
    return $n;
}

function call_request_local_hook(): string {
    $result = req_local_hook();
    // Exercise both cached names at the same dynamic call site.
    foreach (['req_local_hook', 'req_other_hook', 'req_local_hook', 'req_other_hook'] as $hook) {
        $result .= $hook();
    }
    return $result;
}

function hot_sum(int $n): int {
    $s = 0;
    for ($i = 1; $i <= $n; $i++) {
        $s += $i;
    }
    return $s;
}
"#,
    );

    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
require_once __DIR__ . '/lib.php';
// Deliberately DO NOT instantiate ChildCounter during preload so
// `PropInfo::default` lazy `.take()` restoration is tested across requests.
// Touch BaseCounter::$shared once during preload to verify preload mutation
// does not leak into requests either.
BaseCounter::$shared = 999;
preloaded_counter();
"#,
    );

    let req_a = write_file(
        &dir,
        "req_a.php",
        r#"<?php
require_once __DIR__ . '/lib.php';

function req_local_hook(): string {
    return 'HOOK_A';
}

function req_other_hook(): string {
    return 'a';
}

// Check static isolation & parent-child shared static cell topology within request
$s0 = BaseCounter::$shared;
ChildCounter::$shared += 5;
$s1 = BaseCounter::$shared;
$s2 = ChildCounter::$shared;
ChildCounter::$own += 7;
$o1 = ChildCounter::$own;

// Check function & inherited method statics
$fn1 = preloaded_counter();
$fn2 = preloaded_counter();
$m1 = BaseCounter::methodStatic();
$m2 = ChildCounter::methodStatic();

// Check instance defaults (not instantiated during preload), alias, enum, builtin inheritance
$c = new AliasedCounter();
$ex = new CustomEx('boom');

// Check JIT-compiled hot scalar function
$sum = hot_sum(100);

echo implode('|', [
    'A',
    "$s0,$s1,$s2,$o1",
    "$fn1,$fn2,$m1,$m2",
    $c->greet(),
    count($c->items),
    ChildCounter::VERSION,
    ChildCounter::LAZY_VAL,
    APP_TAG,
    array_sum(APP_LIST),
    Color::Red->value,
    Color::from('blue')->name,
    $ex instanceof RuntimeException ? 'ex_ok' : 'ex_bad',
    call_request_local_hook(),
    $sum,
]) . "\n";
"#,
    );

    let req_b = write_file(
        &dir,
        "req_b.php",
        r#"<?php
require_once __DIR__ . '/lib.php';

function req_local_hook(): string {
    return 'HOOK_B';
}

function req_other_hook(): string {
    return 'b';
}

$s0 = BaseCounter::$shared;
BaseCounter::$shared += 2;
$s1 = ChildCounter::$shared;
$o0 = ChildCounter::$own;
$fn1 = preloaded_counter();
$m1 = ChildCounter::methodStatic();
$c = new ChildCounter();
$c->items[] = 99;

echo implode('|', [
    'B',
    "$s0,$s1,$o0",
    "$fn1,$m1",
    $c->greet(),
    count($c->items),
    call_request_local_hook(),
    hot_sum(100),
]) . "\n";
"#,
    );

    // Run 12 alternating requests across 2 worker threads so every worker thread
    // hydrates multiple times and alternates between req_a and req_b (catching
    // any stale statics, stale defaults, or stale fn_cache).
    let mut cmd = Command::new(php_rs_bin());
    cmd.arg("--preload")
        .arg(&preload)
        .arg("--preload-stats")
        .arg("--workers")
        .arg("2")
        .arg("--run")
        .arg(&req_a);
    for i in 1..12 {
        cmd.arg(if i % 2 == 0 { &req_a } else { &req_b });
    }
    let out = cmd.output().expect("run php-rs with --preload");
    assert!(
        out.status.success(),
        "php-rs failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let expected_a = "A|10,15,15,107|1,2,1,2|PRE:base:77|3|1.2.3|42|super-preload|60|red|Blue|ex_ok|HOOK_AHOOK_AaHOOK_Aa|5050";
    let expected_b = "B|10,12,100|1,1|PRE:base:77|4|HOOK_BHOOK_BbHOOK_Bb|5050";

    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 12, "expected 12 output lines, got:\n{stdout}");
    for (i, line) in lines.iter().enumerate() {
        let expected = if i % 2 == 0 { expected_a } else { expected_b };
        assert_eq!(*line, expected, "mismatch on request #{i}");
    }

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("[php-rs preload] captured"),
        "expected preload capture stats in stderr, got:\n{stderr}"
    );
    assert!(
        stderr.contains("[php-rs preload] summary: 12 hydrations"),
        "expected 12 hydrations in summary, got:\n{stderr}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn super_preload_composes_with_symbol_index() {
    let dir = temp_dir("with_index");
    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir).unwrap();

    write_file(
        &dir,
        "composer.json",
        r#"{
    "name": "test/preload-idx",
    "autoload": {
        "psr-4": { "Demo\\": "src/" }
    }
}"#,
    );

    for i in 0..20 {
        write_file(
            &dir,
            &format!("src/Service{i}.php"),
            &format!(
                "<?php\nnamespace Demo;\nclass Service{i} {{\n    public static int $hits = 0;\n    public function id(): int {{ self::$hits++; return {i} * 10 + self::$hits; }}\n}}\n"
            ),
        );
    }

    let idx_path = dir.join("app.phprs-idx");
    let build_out = Command::new(php_rs_bin())
        .arg("index")
        .arg("build")
        .arg("--root")
        .arg(&dir)
        .arg("--precompile")
        .arg("-o")
        .arg(&idx_path)
        .output()
        .expect("build symbol index");
    assert!(
        build_out.status.success(),
        "index build failed: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );

    let preload = write_file(
        &dir,
        "preload.php",
        r#"<?php
for ($i = 0; $i < 20; $i++) {
    class_exists("Demo\\Service{$i}");
}
"#,
    );

    let req = write_file(
        &dir,
        "req.php",
        r#"<?php
$sum = 0;
for ($i = 0; $i < 20; $i++) {
    $cls = "Demo\\Service{$i}";
    $sum += (new $cls())->id();
}
echo "sum=$sum\n";
"#,
    );

    let out = Command::new(php_rs_bin())
        .arg("--index")
        .arg(&idx_path)
        .arg("--preload")
        .arg(&preload)
        .arg("--workers")
        .arg("2")
        .arg("--run")
        .arg(&req)
        .arg(&req)
        .arg(&req)
        .arg(&req)
        .output()
        .expect("run with --index + --preload");
    assert!(
        out.status.success(),
        "index+preload failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // Sum of (i*10 + 1) for i=0..19 = 1900 + 20 = 1920, identical on every request.
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "sum=1920\nsum=1920\nsum=1920\nsum=1920\n"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn super_preload_missing_file_fails_cleanly() {
    let out = Command::new(php_rs_bin())
        .arg("--preload")
        .arg("/nonexistent/phprs_missing_preload_script.php")
        .arg("-r")
        .arg("echo 'never';")
        .output()
        .expect("run php-rs with missing preload");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("failed to open preload script"),
        "expected clean error message, got: {stderr}"
    );
}
