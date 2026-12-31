#[test]
fn getcwd() {
    super::Case::new("basics/getcwd.php", r#"<?php
$cwd = getcwd();
var_dump(is_string($cwd));
var_dump($cwd === getcwd());
var_dump(chdir('tests'));
var_dump(getcwd() === $cwd . '/tests');
var_dump(include 'cases/basics/inc_helper.php');
var_dump($x);
var_dump(chdir($cwd));
var_dump(getcwd() === $cwd);
"#)
        .with_script()
        .fixture("basics/inc_helper.php", super::BASICS_INC_HELPER_PHP.as_bytes())
        .check(b"bool(true)\nbool(true)\nbool(true)\nbool(true)\nint(1)\nstring(3) \"set\"\nbool(true)\nbool(true)\n", 0);
}

#[test]
fn include() {
    super::Case::new(
        "basics/include.php",
        r#"<?php
$x = "old";
include __DIR__ . "/inc_helper.php";
echo $x;
"#,
    )
    .with_script()
    .fixture(
        "basics/inc_helper.php",
        super::BASICS_INC_HELPER_PHP.as_bytes(),
    )
    .check(b"set", 0);
}

#[test]
fn include_directory() {
    super::Case::new("basics/include_directory.php", r#"<?php
// include of a directory: resolve like php_resolve_path (realpath of dirs
// too), then STREAM_OPEN_FOR_INCLUDE rejects !S_ISREG. The first warning
// quotes the resolved path and the strerror open/isatty left behind.

$d = __DIR__ . '/include_directory_tmp';
@mkdir($d);

include $d;

$old = getcwd();
chdir(sys_get_temp_dir());
ini_set('include_path', dirname($d));
include 'include_directory_tmp';

include '/dev/null';

chdir($old);
@rmdir($d);
echo "Done\n";
"#)
        .with_script()
        .check(r#"
Warning: include(@ROOT@/tests/cases/basics/include_directory_tmp): Failed to open stream: Inappropriate ioctl for device in @SCRIPT@ on line 9

Warning: include(): Failed opening '@ROOT@/tests/cases/basics/include_directory_tmp' for inclusion (include_path='.:') in @SCRIPT@ on line 9

Warning: include(@ROOT@/tests/cases/basics/include_directory_tmp): Failed to open stream: Inappropriate ioctl for device in @SCRIPT@ on line 14

Warning: include(): Failed opening 'include_directory_tmp' for inclusion (include_path='@ROOT@/tests/cases/basics') in @SCRIPT@ on line 14

Warning: include(/dev/null): Failed to open stream: Inappropriate ioctl for device in @SCRIPT@ on line 16

Warning: include(): Failed opening '/dev/null' for inclusion (include_path='@ROOT@/tests/cases/basics') in @SCRIPT@ on line 16
Done
"#.as_bytes(), 0);
}

#[test]
fn include_path() {
    super::Case::new(
        "basics/include_path.php",
        r#"<?php
// the included file is reported by its realpath: the "./" is removed
try {
    include __DIR__ . "/inc_sub/./helper.inc";
} catch (Exception $e) {
    echo $e->getFile(), ":", $e->getLine(), "\n";
}
"#,
    )
    .with_script()
    .fixture(
        "basics/inc_sub/helper.inc",
        super::BASICS_INC_SUB_HELPER_INC.as_bytes(),
    )
    .fixture(
        "functions/inc_redeclare/helper.inc",
        super::FUNCTIONS_INC_REDECLARE_HELPER_INC.as_bytes(),
    )
    .check(
        r#"
Warning: from helper in @ROOT@/tests/cases/basics/inc_sub/helper.inc on line 2
@ROOT@/tests/cases/basics/inc_sub/helper.inc:3
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn include_replaced_file() {
    super::Case::new("basics/include_replaced_file.php", super::shared::BASICS_INCLUDE_REPLACED_FILE)
        .check(b"string(3) \"one\"\nbool(true)\nstring(3) \"two\"\nbool(true)\nbool(false)\nbool(false)\nstring(3) \"end\"\n", 0);
}

#[test]
fn include_scope() {
    super::Case::new(
        "basics/include_scope.php",
        r#"<?php
// An include/eval frame's CVs are the caller's variables (PHP's
// attach_symbol_table): a missing one is still undefined, values the
// snippet writes land back in the caller, and unset() reaches the caller's cell.
$gone = 1;
include __DIR__ . '/inc_scope/helper.inc';
var_dump($set, isset($gone));
eval('echo $missing2, "\n";');
eval('global $h; var_dump($h);');
"#,
    )
    .with_script()
    .fixture(
        "basics/inc_scope/helper.inc",
        super::BASICS_INC_SCOPE_HELPER_INC.as_bytes(),
    )
    .fixture(
        "functions/inc_redeclare/helper.inc",
        super::FUNCTIONS_INC_REDECLARE_HELPER_INC.as_bytes(),
    )
    .check(
        r#"
Warning: Undefined variable $missing in @ROOT@/tests/cases/basics/inc_scope/helper.inc on line 2

NULL
string(12) "from include"
bool(false)

Warning: Undefined variable $missing2 in @SCRIPT@(8) : eval()'d code on line 1

NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn included_files() {
    super::Case::new(
        "basics/included_files.php",
        r#"<?php
include __DIR__ . '/inc_helper.php';
include_once __DIR__ . '/inc_helper.php';

$files = get_included_files();
var_dump($files === [
    __FILE__,
    __DIR__ . '/inc_helper.php',
]);
var_dump(get_required_files() === $files);
"#,
    )
    .with_script()
    .fixture(
        "basics/inc_helper.php",
        super::BASICS_INC_HELPER_PHP.as_bytes(),
    )
    .check(b"bool(true)\nbool(true)\n", 0);
}
