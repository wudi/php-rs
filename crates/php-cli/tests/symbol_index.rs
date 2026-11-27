use std::fs;
use std::process::Command;

fn php_rs_bin() -> &'static str {
    env!("CARGO_BIN_EXE_php-rs")
}

#[test]
fn indexed_isolated_frames_share_auto_globals_without_caller_locals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sources = root.join("src");
    fs::create_dir(&sources).unwrap();
    fs::write(
        sources.join("library.php"),
        r#"<?php
namespace Indexed;
$_GET['shared'] .= ':indexed';
$local = 'library';
$only_in_library = true;
if (!function_exists(__NAMESPACE__ . '\\read_shared')) {
    function read_shared() { return $_GET['shared']; }
}
"#,
    )
    .unwrap();
    let entry = root.join("entry.php");
    fs::write(
        &entry,
        r#"<?php
$_GET = ['shared' => 'before'];
$local = 'caller';
echo \Indexed\read_shared(), '|', $_GET['shared'], '|', $local, '|',
    isset($GLOBALS['only_in_library']) ? 'leak' : 'isolated', "\n";
"#,
    )
    .unwrap();
    let index = root.join("isolated.idx");
    let build = Command::new(php_rs_bin())
        .args([
            "index",
            "build",
            sources.to_str().unwrap(),
            "--precompile",
            "--root",
            root.to_str().unwrap(),
            "-o",
            index.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    fs::remove_dir_all(sources).unwrap();
    let run = Command::new(php_rs_bin())
        .args([
            "-n",
            "--index",
            index.to_str().unwrap(),
            entry.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        run.stdout,
        b"before:indexed|before:indexed|caller|isolated\n"
    );
    assert!(
        run.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn builtin_symbol_index_loads_classes_functions_constants_and_eager_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src/Contracts")).unwrap();
    fs::create_dir_all(root.join("src/Models")).unwrap();
    fs::create_dir_all(root.join("src/Helpers")).unwrap();

    fs::write(
        root.join("src/Contracts/Named.php"),
        r#"<?php
namespace App\Contracts;
interface Named {
    public function name(): string;
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Models/HasTag.php"),
        r#"<?php
namespace App\Models;
trait HasTag {
    public function tag(): string { return 'v1'; }
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Models/Role.php"),
        r#"<?php
namespace App\Models;
enum Role: string {
    case Admin = 'admin';
    case Guest = 'guest';
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Models/BaseEntity.php"),
        r#"<?php
namespace App\Models;
abstract class BaseEntity {
    public function kind(): string { return 'entity'; }
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Models/User.php"),
        r#"<?php
namespace App\Models;
use App\Contracts\Named;
class User extends BaseEntity implements Named {
    use HasTag;
    public function __construct(private string $n, public Role $role) {}
    public function name(): string { return $this->n; }
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Helpers/funcs.php"),
        r#"<?php
namespace App\Helpers;
const VERSION = '2.5';
define('GLOBAL_BANNER', 'HELLO');
if (!function_exists('App\Helpers\shout')) {
    function shout(string $s): string {
        return strtoupper($s) . '!';
    }
}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Helpers/unused.php"),
        r#"<?php
namespace App\Helpers;
echo "SHOULD_NOT_LOAD\n";
function never_called(): void {}
"#,
    )
    .unwrap();

    fs::write(
        root.join("src/eager.php"),
        r#"<?php
$GLOBALS['EAGER_RAN'] = 'yes';
"#,
    )
    .unwrap();

    fs::write(
        root.join("main.php"),
        r#"<?php
use App\Models\User;
use App\Models\Role;
use function App\Helpers\shout;

$u = new User('alice', Role::Admin);
echo $u->kind(), '|', $u->name(), '|', $u->tag(), '|', $u->role->value, "\n";
echo shout('ok'), '|', \APP\HELPERS\VERSION, '|', GLOBAL_BANNER, "\n";
echo 'eager=', ($GLOBALS['EAGER_RAN'] ?? 'no'), "\n";
echo 'unused_loaded=', (in_array(realpath(__DIR__ . '/src/Helpers/unused.php'), get_included_files(), true) ? 'yes' : 'no'), "\n";
"#,
    )
    .unwrap();

    let idx_path = root.join("app.idx");

    // 1. Build the binary symbol index.
    let build = Command::new(php_rs_bin())
        .args([
            "index",
            "build",
            root.join("src").to_str().unwrap(),
            "--root",
            root.to_str().unwrap(),
            "--eager",
            root.join("src/eager.php").to_str().unwrap(),
            "-o",
            idx_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "index build failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    // 2. Inspect with `index info`.
    let info = Command::new(php_rs_bin())
        .args(["index", "info", idx_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(info.status.success());
    let info_out = String::from_utf8_lossy(&info.stdout);
    assert!(info_out.contains("Classes:       5"), "info:\n{info_out}");
    assert!(info_out.contains("Functions:     2"), "info:\n{info_out}");
    assert!(info_out.contains("Constants:     2"), "info:\n{info_out}");
    assert!(info_out.contains("Eager files:   1"), "info:\n{info_out}");

    // 3. Execute main.php with --index (no require/autoload.php anywhere!).
    let run = Command::new(php_rs_bin())
        .args([
            "--index",
            idx_path.to_str().unwrap(),
            root.join("main.php").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "entity|alice|v1|admin\nOK!|2.5|HELLO\neager=yes\nunused_loaded=no\n"
    );

    // 4. Execute concurrently across a multi-worker pool (warm lock-free template reuse!).
    let main_str = root.join("main.php").to_str().unwrap().to_string();
    let pool = Command::new(php_rs_bin())
        .args([
            "--index",
            idx_path.to_str().unwrap(),
            "--workers",
            "4",
            "--run",
            &main_str,
            &main_str,
            &main_str,
            &main_str,
            &main_str,
            &main_str,
            &main_str,
            &main_str,
        ])
        .output()
        .unwrap();
    assert!(
        pool.status.success(),
        "worker pool failed: stderr={}",
        String::from_utf8_lossy(&pool.stderr)
    );
    let expected_once = "entity|alice|v1|admin\nOK!|2.5|HELLO\neager=yes\nunused_loaded=no\n";
    assert_eq!(
        String::from_utf8_lossy(&pool.stdout),
        expected_once.repeat(8)
    );
}

#[test]
fn precompiled_index_runs_with_sources_deleted_and_composer_discovery() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("helpers")).unwrap();

    fs::write(
        root.join("composer.json"),
        r#"{
  "name": "test/precompile",
  "autoload": {
    "psr-4": { "Demo\\": "src/" },
    "files": ["helpers/math.php", "helpers/boot.php"]
  }
}"#,
    )
    .unwrap();

    fs::write(
        root.join("src/Base.php"),
        "<?php\nnamespace Demo;\nabstract class Base { public function base(): int { return 10; } }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/ChildA.php"),
        "<?php\nnamespace Demo;\nclass ChildA extends Base { public function val(): int { return $this->base() + 1; } }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/ChildB.php"),
        "<?php\nnamespace Demo;\nclass ChildB extends Base { public function val(): int { return $this->base() + 2; } }\n",
    )
    .unwrap();
    fs::write(
        root.join("helpers/math.php"),
        "<?php\nnamespace Demo;\nconst OFFSET = 100;\nfunction add_offset(int $n): int { return $n + OFFSET; }\n",
    )
    .unwrap();
    // Pure side-effect file in composer autoload.files -> auto-marked eager!
    fs::write(
        root.join("helpers/boot.php"),
        "<?php\n$GLOBALS['BOOT_OK'] = 'ready';\n",
    )
    .unwrap();

    fs::write(
        root.join("entry.php"),
        r#"<?php
$a = new \Demo\ChildA();
$b = new \Demo\ChildB();
echo \Demo\add_offset($a->val() + $b->val()), '|', $GLOBALS['BOOT_OK'], "\n";
"#,
    )
    .unwrap();

    let idx_path = root.join("precompiled.idx");
    let build = Command::new(php_rs_bin())
        .args([
            "index",
            "build",
            "--composer",
            "--precompile",
            "-j",
            "2",
            "--root",
            root.to_str().unwrap(),
            "-o",
            idx_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "precompile build failed: stdout={} stderr={}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    // Delete ALL indexed PHP source files from disk to prove 100% AOT bytecode execution!
    fs::remove_dir_all(root.join("src")).unwrap();
    fs::remove_dir_all(root.join("helpers")).unwrap();

    let run = Command::new(php_rs_bin())
        .args([
            "--index",
            idx_path.to_str().unwrap(),
            root.join("entry.php").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "zero-source run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "123|ready\n");
}
