#[test]
fn dir_stream_seek() {
    super::Case::new(
        "fs/dir_stream_seek.php",
        r#"<?php
// a directory stream has no stat and its only seek is rewinddir()
// (plain_wrapper.c:1098-1108)
$d = sys_get_temp_dir() . "/fsprobe_dirseek_" . getmypid();
@mkdir($d);
file_put_contents("$d/a.txt", "x");
$h = opendir($d);
var_dump(fstat($h));
while (readdir($h) !== false) {}
var_dump(fseek($h, 20));
$names = [];
while (($n = readdir($h)) !== false) { $names[] = $n; }
sort($names);
var_dump($names);
var_dump(fseek($h, 20, SEEK_END));
// ftell() on a dir stream reports uninitialized stream->position in php,
// so it is not compared here
var_dump(rewind($h));
closedir($h);
unlink("$d/a.txt");
rmdir($d);
"#,
    )
    .check(
        r#"bool(false)
int(0)
array(3) {
  [0]=>
  string(1) "."
  [1]=>
  string(2) ".."
  [2]=>
  string(5) "a.txt"
}
int(0)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn edges() {
    super::Case::new("fs/edges.php", r#"<?php
function show($l, $v) { echo $l, " => "; var_export($v); echo "\n"; }

$d = sys_get_temp_dir() . "/fsedges_" . getmypid();
mkdir($d);
chdir($d);
file_put_contents("$d/f.txt", "abcdefghij");

show("neg1", file_get_contents("f.txt", false, null, -3));
show("negall", file_get_contents("f.txt", false, null, -10));
show("negpast", @file_get_contents("f.txt", false, null, -11));
show("negofflen", file_get_contents("f.txt", false, null, -5, 2));
show("poslen", file_get_contents("f.txt", false, null, 2, 3));

$s = stat("f.txt");
echo "statkeys:";
foreach ($s as $k => $v) { echo " ", var_export($k, true); }
echo "\n";

$old = umask(0027);
mkdir("$d/sub");
show("mode", fileperms("$d/sub") & 0777);
mkdir("$d/sub2", 0700);
show("mode2", fileperms("$d/sub2") & 0777);
touch("$d/tf");
show("touchmode", fileperms("$d/tf") & 0777);
umask($old);

mkdir("$d/sd");
foreach (["b", "a", "A", "10", "2", ".hidden"] as $n) file_put_contents("$d/sd/$n", "");
show("scandir", scandir("$d/sd"));
show("scandirdesc", scandir("$d/sd", 1));

$ini = "[sec]\nname = \"hello world\"\nflag = true\nnum = 12\n; comment\nbare = value\n[sec2]\nx = 1\n";
show("ini", parse_ini_string($ini, true));
show("iniraw", parse_ini_string($ini, true, 1));
show("ininosec", parse_ini_string($ini));
show("words", parse_ini_string("a=on\nb=off\nc=yes\nd=no\ne=none\nf=null\n"));

show("globmiss", glob("no-such-*"));
show("globnocheck", glob("no-such-*", 16));
show("globhit", glob("f.*"));

symlink("$d/missing-target", "$d/dang");
show("dang", realpath("$d/dang"));
show("danglink", is_link("$d/dang"));

foreach (scandir("$d/sd") as $n) if ($n !== "." && $n !== "..") unlink("$d/sd/$n");
rmdir("$d/sd");
rmdir("$d/sub"); rmdir("$d/sub2");
unlink("$d/f.txt"); unlink("$d/tf"); unlink("$d/dang");
rmdir($d);
"#)
        .check(b"neg1 => 'hij'\nnegall => 'abcdefghij'\nnegpast => false\nnegofflen => 'fg'\nposlen => 'cde'\nstatkeys: 0 1 2 3 4 5 6 7 8 9 10 11 12 'dev' 'ino' 'mode' 'nlink' 'uid' 'gid' 'rdev' 'size' 'atime' 'mtime' 'ctime' 'blksize' 'blocks'\nmode => 488\nmode2 => 448\ntouchmode => 416\nscandir => array (\n  0 => '.',\n  1 => '..',\n  2 => '.hidden',\n  3 => '10',\n  4 => '2',\n  5 => 'a',\n  6 => 'b',\n)\nscandirdesc => array (\n  0 => 'b',\n  1 => 'a',\n  2 => '2',\n  3 => '10',\n  4 => '.hidden',\n  5 => '..',\n  6 => '.',\n)\nini => array (\n  'sec' => \n  array (\n    'name' => 'hello world',\n    'flag' => '1',\n    'num' => '12',\n    'bare' => 'value',\n  ),\n  'sec2' => \n  array (\n    'x' => '1',\n  ),\n)\niniraw => array (\n  'sec' => \n  array (\n    'name' => 'hello world',\n    'flag' => 'true',\n    'num' => '12',\n    'bare' => 'value',\n  ),\n  'sec2' => \n  array (\n    'x' => '1',\n  ),\n)\nininosec => array (\n  'name' => 'hello world',\n  'flag' => '1',\n  'num' => '12',\n  'bare' => 'value',\n  'x' => '1',\n)\nwords => array (\n  'a' => '1',\n  'b' => '',\n  'c' => '1',\n  'd' => '',\n  'e' => '',\n  'f' => '',\n)\nglobmiss => array (\n)\nglobnocheck => array (\n  0 => 'no-such-*',\n)\nglobhit => array (\n  0 => 'f.txt',\n)\ndang => false\ndanglink => true\n", 0);
}

#[test]
fn empty_path() {
    super::Case::new("fs/empty_path.php", r#"<?php
// An empty path must reach the syscalls as "" (ENOENT), never as the cwd:
// chmod("")/mkdir("")/touch("") used to hit the current directory. realpath()
// is the one exception (VCWD_REALPATH resolves "" to the cwd).
$d = sys_get_temp_dir() . "/fsprobe_empty_" . getmypid() . "_" . mt_rand();
@mkdir($d);
chdir($d);
file_put_contents("f.txt", "x");
function show($l, $v) {
    echo $l, " => "; var_export($v); echo "\n";
}

show("realpath-is-cwd", realpath("") === getcwd());
show("glob", glob(""));
show("opendir", opendir(""));
show("disk_free_space", disk_free_space(""));
show("rmdir", rmdir(""));
show("mkdir", mkdir(""));
show("chmod", chmod("", 0755));
show("chmod-null", chmod(null, null));
show("chown", chown("", 0));
show("touch", touch(""));
show("is_dir", is_dir(""));
show("file_exists", file_exists(""));
show("filesize", filesize(""));
show("lstat", lstat(""));
show("stat", stat(""));
show("unlink", unlink(""));

// the cwd itself must be untouched by all of the above
show("mode", decoct(fileperms(".") & 0777));
show("intact", is_dir(getcwd()) && file_get_contents("f.txt") === "x");

unlink("f.txt");
chdir("/");
@rmdir($d);
"#)
        .check(r#"realpath-is-cwd => true
glob => array (
)
opendir => false
disk_free_space => false

Warning: rmdir(): No such file or directory in Standard input code on line 17
rmdir => false

Warning: mkdir(): No such file or directory in Standard input code on line 18
mkdir => false

Warning: chmod(): No such file or directory in Standard input code on line 19
chmod => false

Deprecated: chmod(): Passing null to parameter #1 ($filename) of type string is deprecated in Standard input code on line 20

Deprecated: chmod(): Passing null to parameter #2 ($permissions) of type int is deprecated in Standard input code on line 20

Warning: chmod(): No such file or directory in Standard input code on line 20
chmod-null => false

Warning: chown(): No such file or directory in Standard input code on line 21
chown => false
touch => false
is_dir => false
file_exists => false
filesize => false
lstat => false
stat => false

Warning: unlink(): No such file or directory in Standard input code on line 28
unlink => false
mode => '755'
intact => true
"#.as_bytes(), 0);
}

#[test]
fn file_get_contents_bounded_directory() {
    super::Case::new("fs/file_get_contents_bounded_directory.php", r#"<?php
// A small explicit limit is also the size quoted on the first read error.
var_dump(file_get_contents(__DIR__, false, null, 0, 16384));
"#)
        .with_script()
        .check(r#"
Notice: file_get_contents(): Read of 16384 bytes failed with errno=21 Is a directory in @SCRIPT@ on line 3
string(0) ""
"#.as_bytes(), 0);
}

#[test]
fn flock_basic() {
    super::Case::new(
        "fs/flock_basic.php",
        r#"<?php
// a directory stream's ops have no set_option (plain_wrapper.c:1104), so
// flock() is a silent false; wouldblock is reset to 0 before every attempt
// (file.c:197), and -1 is LOCK_UN after `& PHP_LOCK_UN` (file.c:191)
$d = sys_get_temp_dir() . "/fsprobe_flock_" . getmypid();
@mkdir($d);
$h = opendir($d);
var_dump(flock($h, LOCK_SH | LOCK_NB), flock($h, LOCK_UN));
closedir($h);
rmdir($d);
$f = fopen(__FILE__, "r");
$would = 7;
var_dump(flock($f, LOCK_SH | LOCK_NB, $would), $would);
var_dump(flock($f, LOCK_UN, $would), $would);
var_dump(flock($f, -1));
"#,
    )
    .with_script()
    .check(
        b"bool(false)\nbool(false)\nbool(true)\nint(0)\nbool(true)\nint(0)\nbool(true)\n",
        0,
    );
}

#[test]
fn ftok() {
    super::Case::new("fs/ftok.php", r#"<?php
// ftok(): pathname + one-byte project id → System V IPC key (ext/standard/ftok.c).

function show($label, $fn) {
    echo "== $label ==\n";
    try {
        $value = $fn();
        $ids = ['file'=>'p', 'again'=>'p', 'other-id'=>'q', 'nul-id'=>"\0", 'high-id'=>"\xFF", 'dir'=>'p', 'named'=>'p', 'basedir-in'=>'a'];
        if (isset($ids[$label])) {
            $path = match ($label) { 'dir'=>__DIR__, 'basedir-in'=>'f', default=>__FILE__ };
            $stat = stat($path);
            $expected = (ord($ids[$label]) << 24) | (($stat['dev'] & 255) << 16) | ($stat['ino'] & 65535);
            var_dump(is_int($value), ($value & 0xffffffff) === $expected);
        } else {
            var_dump($value);
        }
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$here = __FILE__;
show("file", fn() => ftok($here, "p"));
show("again", fn() => ftok($here, "p"));
show("other-id", fn() => ftok($here, "q"));
show("nul-id", fn() => ftok($here, "\0"));
show("high-id", fn() => ftok($here, "\xFF"));
show("dir", fn() => ftok(__DIR__, "p"));

show("empty", fn() => ftok("", "a"));
show("proj-empty", fn() => ftok($here, ""));
show("proj-long", fn() => ftok($here, "ab"));
show("proj-utf8", fn() => ftok($here, "é"));
show("path-nul", fn() => ftok("a\0b", "a"));
show("both-bad", fn() => ftok("a\0b", []));
show("empty-proj", fn() => ftok("", "ab"));
show("missing", fn() => ftok("/no/such/ftok-path-xyz", "q"));
show("int-proj", fn() => ftok($here, 65));
show("null-file", fn() => ftok(null, "a"));
show("arr-file", fn() => ftok([], "a"));
show("too-few", fn() => ftok($here));
show("too-many", fn() => ftok($here, "a", "b"));
show("named", fn() => ftok(project_id: "p", filename: $here));
show("strict", fn() => eval('declare(strict_types=1); return ftok(".", 65);'));

// Relative names stay in the warning text; both interpreters share this tree.
$base = "php_rs_ftok_case";
@mkdir("$base/ok", 0777, true);
file_put_contents("$base/ok/f", "x");
chdir("$base/ok");
ini_set("open_basedir", ".");
show("basedir-in", fn() => ftok("f", "a"));
show("basedir-out", fn() => ftok("..", "a"));
show("basedir-missing", fn() => ftok("nope", "a"));
"#)
        .with_script()
        .check(r#"== file ==
bool(true)
bool(true)
== again ==
bool(true)
bool(true)
== other-id ==
bool(true)
bool(true)
== nul-id ==
bool(true)
bool(true)
== high-id ==
bool(true)
bool(true)
== dir ==
bool(true)
bool(true)
== empty ==
ValueError: ftok(): Argument #1 ($filename) must not be empty
== proj-empty ==
ValueError: ftok(): Argument #2 ($project_id) must be a single character
== proj-long ==
ValueError: ftok(): Argument #2 ($project_id) must be a single character
== proj-utf8 ==
ValueError: ftok(): Argument #2 ($project_id) must be a single character
== path-nul ==
ValueError: ftok(): Argument #1 ($filename) must not contain any null bytes
== both-bad ==
ValueError: ftok(): Argument #1 ($filename) must not contain any null bytes
== empty-proj ==
ValueError: ftok(): Argument #1 ($filename) must not be empty
== missing ==

Warning: ftok(): ftok() failed - No such file or directory in @SCRIPT@ on line 37
int(-1)
== int-proj ==
ValueError: ftok(): Argument #2 ($project_id) must be a single character
== null-file ==

Deprecated: ftok(): Passing null to parameter #1 ($filename) of type string is deprecated in @SCRIPT@ on line 39
ValueError: ftok(): Argument #1 ($filename) must not be empty
== arr-file ==
TypeError: ftok(): Argument #1 ($filename) must be of type string, array given
== too-few ==
ArgumentCountError: ftok() expects exactly 2 arguments, 1 given
== too-many ==
ArgumentCountError: ftok() expects exactly 2 arguments, 3 given
== named ==
bool(true)
bool(true)
== strict ==
TypeError: ftok(): Argument #2 ($project_id) must be of type string, int given
== basedir-in ==
bool(true)
bool(true)
== basedir-out ==

Warning: ftok(): open_basedir restriction in effect. File(..) is not within the allowed path(s): (@ROOT@/php_rs_ftok_case/ok) in @SCRIPT@ on line 53
int(-1)
== basedir-missing ==

Warning: ftok(): ftok() failed - No such file or directory in @SCRIPT@ on line 54
int(-1)
"#.as_bytes(), 0);
}

#[test]
fn glob_byte_paths() {
    super::Case::new("fs/glob_byte_paths.php", r#"<?php
$cwd = getcwd();
$directory = tempnam(sys_get_temp_dir(), 'glob');
unlink($directory);
mkdir($directory);
chdir($directory);
$files = ['a', 'b', 'c1', 'c2', '.hidden', 'a*b', 'left{brace', "raw-\xff", "raw-\xc3\xa9"];
// Some filesystems reject non-UTF-8 names.
$files = array_filter($files, static fn ($name) => @touch($name));
mkdir('folder');
symlink('folder', 'folder-link');
symlink('absent', 'dangling');

foreach ([
    ['{c?,a,b}', GLOB_BRACE],
    ['{a,,b}', GLOB_BRACE],
    ['{}', GLOB_BRACE | GLOB_NOCHECK],
    ['{b,{missing,a}}', GLOB_BRACE | GLOB_NOCHECK],
    ['a\\*b', 0],
    ['a\\*b', GLOB_NOESCAPE | GLOB_NOCHECK],
    ['left{brace', GLOB_BRACE],
    ['c[[:digit:]]', 0],
    ['[[:alnum:]]x', 0],
    ['c[^2]', 0],
    ['raw-?', 0],
    ['raw-??', 0],
    ['.*', 0],
    ['folder*', GLOB_MARK],
    ['dangling', 0],
    ['folder*//', 0],
] as [$pattern, $flags]) {
    echo $pattern, ': ', implode(' ', array_map('bin2hex', glob($pattern, $flags))), "\n";
}

unlink('dangling');
unlink('folder-link');
rmdir('folder');
foreach ($files as $name) {
    unlink($name);
}
chdir($cwd);
rmdir($directory);
"#)
        .check(b"{c?,a,b}: 6331 6332 61 62\n{a,,b}: 61 62\n{}: 7b7d\n{b,{missing,a}}: 62 6d697373696e67 61\na\\*b: 612a62\na\\*b: 615c2a62\nleft{brace: \nc[[:digit:]]: 6331 6332\n[[:alnum:]]x: 61 62\nc[^2]: 6331\nraw-?: \nraw-??: 7261772dc3a9\n.*: 2e 2e2e 2e68696464656e\nfolder*: 666f6c6465722d6c696e6b2f 666f6c6465722f\ndangling: 64616e676c696e67\nfolder*//: 666f6c6465722d6c696e6b2f2f 666f6c6465722f2f\n", 0);
}

#[test]
fn ini_file() {
    super::Case::new("fs/ini_file.php", r#"<?php
// parse_ini_file: an empty path is a ValueError (basic_functions.c:2504), and
// the file goes through stream_fixup, so a data:// URL needs
// allow_url_include like an include does (stream.c:137).
function t($label, $fn) {
    echo $label, ": ";
    try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
t("empty", fn() => parse_ini_file(""));
t("missing", fn() => parse_ini_file(__DIR__ . "/nope.ini"));
t("data", fn() => parse_ini_file("data://text/plain,a=1"));
"#)
        .with_script()
        .check(b"empty: ValueError: parse_ini_file(): Argument #1 ($filename) must not be empty\nmissing: \nWarning: parse_ini_file(@ROOT@/tests/cases/fs/nope.ini): Failed to open stream: No such file or directory in @SCRIPT@ on line 10\nbool(false)\ndata: \nWarning: parse_ini_file(): data:// wrapper is disabled in the server configuration by allow_url_include=0 in @SCRIPT@ on line 11\n\nWarning: parse_ini_file(data://text/plain,a=1): Failed to open stream: no suitable wrapper could be found in @SCRIPT@ on line 11\nbool(false)\n", 0);
}

#[test]
fn links() {
    super::Case::new(
        "fs/links.php",
        r#"<?php
// symlink()/link() expand both paths the way link.c does; the probe dir is
// unique per run and masked out of the output.
$d = sys_get_temp_dir() . "/fsprobe_links_" . getmypid() . "_" . mt_rand();
@mkdir($d);
@mkdir("$d/sub");
file_put_contents("$d/f.txt", "hi");
chdir($d);
function show($l, $v) {
    global $d;
    if (is_string($v)) { $v = str_replace($d, 'PROBE', $v); }
    echo $l, " => "; var_export($v); echo "\n";
}

// a dangling target: the expansion of a nonexistent tail succeeds, so the link
// is created and stores the target verbatim
show("dang", symlink("$d/missing", "$d/dang"));
show("dang-target", readlink("$d/dang") === "$d/missing");
show("dang-realpath", realpath("$d/dang"));

// relative target
show("rel", symlink("f.txt", "$d/rel"));
show("rel-read", readlink("$d/rel"));
show("rel-realpath", realpath("$d/rel") === realpath("$d/f.txt"));

// a nonexistent parent directory in the link path fails
show("noparent", symlink("f.txt", "$d/nodir/x"));

// an empty target fails
show("empty", symlink("", "$d/e"));

// a trailing slash on an existing file is not a directory
show("trailslash", symlink("f.txt/", "$d/ts"));

// a missing component before `..` is popped again, so this succeeds
show("dotdot", symlink("nope/../f.txt", "$d/dd"));
show("dotdot-read", readlink("$d/dd"));

// hard links need the target to exist
show("hard", link("$d/f.txt", "$d/h.txt"));
show("hard-same", file_get_contents("$d/h.txt"));
show("hard-missing", link("$d/nope", "$d/h2.txt"));

array_map('unlink', glob("$d/{dang,rel,dd,h.txt}", GLOB_BRACE));
@unlink("$d/f.txt"); @rmdir("$d/sub"); @rmdir($d);
"#,
    )
    .check(
        r#"dang => true
dang-target => true
dang-realpath => false
rel => true
rel-read => 'f.txt'
rel-realpath => true

Warning: symlink(): No such file or directory in Standard input code on line 27
noparent => false

Warning: symlink(): No such file or directory in Standard input code on line 30
empty => false

Warning: symlink(): No such file or directory in Standard input code on line 33
trailslash => false
dotdot => true
dotdot-read => 'nope/../f.txt'
hard => true
hard-same => 'hi'

Warning: link(): No such file or directory in Standard input code on line 42
hard-missing => false
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn mkdir_empty_path() {
    super::Case::new(
        "fs/mkdir_empty_path.php",
        r#"<?php
var_dump(is_dir(''), mkdir(''), mkdir('', 0777, true));
"#,
    )
    .check(
        r#"
Warning: mkdir(): No such file or directory in Standard input code on line 2

Warning: mkdir(): Invalid path in Standard input code on line 2
bool(false)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn open_basedir() {
    super::Case::new("fs/open_basedir.php", r#"<?php
// open_basedir guards the plain-files wrappers and the stat/access helpers,
// and each site quotes the path as written.
$base = "php_rs_ob_case";
@mkdir("$base/ok", 0777, true);
@mkdir("$base/bad", 0777, true);
chdir("$base/ok");

// the basedir is relative, so the warning text stays stable across runs
ini_set('open_basedir', '..');

foreach ([
    'file_exists' => fn() => file_exists('../bad'),
    'file_get_contents' => fn() => file_get_contents('../bad'),
    'file' => fn() => file("../bad"),
    'chdir' => fn() => chdir('../bad'),
    'chmod' => fn() => chmod('../bad', 0777),
    'is_dir' => fn() => is_dir('../bad'),
    'is_readable' => fn() => is_readable('../bad'),
    'is_writable' => fn() => is_writable('../bad'),
    'filesize' => fn() => filesize('../bad'),
    'scandir' => fn() => scandir('../bad'),
    'glob' => fn() => glob('../*'),
] as $name => $f) {
    echo "-- $name --\n";
    var_dump($f());
}

chdir("../..");
@rmdir("$base/ok");
@rmdir("$base/bad");
@rmdir($base);
"#)
        .check(r#"-- file_exists --
bool(true)
-- file_get_contents --

Notice: file_get_contents(): Read of 8256 bytes failed with errno=21 Is a directory in Standard input code on line 14
string(0) ""
-- file --

Notice: file(): Read of 8192 bytes failed with errno=21 Is a directory in Standard input code on line 15
array(0) {
}
-- chdir --
bool(true)
-- chmod --
bool(true)
-- is_dir --
bool(true)
-- is_readable --
bool(true)
-- is_writable --
bool(true)
-- filesize --
int(64)
-- scandir --
array(2) {
  [0]=>
  string(1) "."
  [1]=>
  string(2) ".."
}
-- glob --
array(2) {
  [0]=>
  string(6) "../bad"
  [1]=>
  string(5) "../ok"
}

Warning: chdir(): open_basedir restriction in effect. File(../..) is not within the allowed path(s): (@ROOT@/php_rs_ob_case) in Standard input code on line 29
"#.as_bytes(), 0);
}

#[test]
fn open_basedir_include() {
    super::Case::new("fs/open_basedir_include.php", r#"<?php
// realpath() and include/require check the resolved path. A symlink inside
// the basedir whose target is outside is rejected, and a missing outside
// path warns with the path as written.
$base = getcwd() . "/php_rs_ob_inc";
@mkdir("$base/ok", 0777, true);
@mkdir("$base/bad", 0777, true);
file_put_contents("$base/ok/in.php", "<?php echo \"IN\\n\";");
file_put_contents("$base/ok/in2.php", "<?php echo \"IN2\\n\";");
file_put_contents("$base/bad/out.php", "<?php echo \"OUT\\n\";");
@unlink("$base/ok/link.php");
symlink("$base/bad/out.php", "$base/ok/link.php");
ini_set("open_basedir", "$base/ok");

echo "-- realpath bad --\n";
var_dump(realpath("$base/bad/out.php"));
echo "-- realpath link --\n";
var_dump(realpath("$base/ok/link.php"));
echo "-- realpath ok --\n";
var_dump(realpath("$base/ok/in.php") === "$base/ok/in.php" || is_string(realpath("$base/ok/in.php")));
echo "-- realpath missing bad --\n";
var_dump(realpath("$base/bad/missing.php"));
echo "-- realpath missing ok --\n";
var_dump(realpath("$base/ok/missing.php"));

echo "-- include bad --\n";
var_dump(include "$base/bad/out.php");
echo "-- include link --\n";
var_dump(include "$base/ok/link.php");
echo "-- include missing bad --\n";
var_dump(include "$base/bad/missing.php");
echo "-- include missing ok --\n";
var_dump(include "$base/ok/missing.php");
echo "-- include ok --\n";
var_dump(include "$base/ok/in.php");
echo "-- include_once ok --\n";
var_dump(include_once "$base/ok/in.php");
echo "-- include_once bad --\n";
var_dump(include_once "$base/bad/out.php");
var_dump(include_once "$base/bad/out.php");
echo "-- file bad --\n";
var_dump(include "file://$base/bad/out.php");
echo "-- file missing --\n";
var_dump(include "file://$base/bad/missing.php");
echo "-- file ok --\n";
var_dump(include "file://$base/ok/in2.php");
chdir("$base/ok");
echo "-- rel --\n";
var_dump(include "../bad/out.php");
echo "-- rel missing --\n";
var_dump(include "../bad/missing.php");
echo "-- require --\n";
try {
    var_dump(require "$base/bad/out.php");
} catch (Error $e) {
    echo "caught\n";
}
"#)
        .check(r#"-- realpath bad --

Warning: realpath(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 16
bool(false)
-- realpath link --

Warning: realpath(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 18
bool(false)
-- realpath ok --
bool(true)
-- realpath missing bad --
bool(false)
-- realpath missing ok --
bool(false)
-- include bad --

Warning: include(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 27

Warning: include(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 27

Warning: include(): Failed opening '@ROOT@/php_rs_ob_inc/bad/out.php' for inclusion (include_path='.:') in Standard input code on line 27
bool(false)
-- include link --

Warning: include(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 29

Warning: include(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 29

Warning: include(): Failed opening '@ROOT@/php_rs_ob_inc/ok/link.php' for inclusion (include_path='.:') in Standard input code on line 29
bool(false)
-- include missing bad --

Warning: include(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/missing.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 31

Warning: include(@ROOT@/php_rs_ob_inc/bad/missing.php): Failed to open stream: Operation not permitted in Standard input code on line 31

Warning: include(): Failed opening '@ROOT@/php_rs_ob_inc/bad/missing.php' for inclusion (include_path='.:') in Standard input code on line 31
bool(false)
-- include missing ok --

Warning: include(@ROOT@/php_rs_ob_inc/ok/missing.php): Failed to open stream: No such file or directory in Standard input code on line 33

Warning: include(): Failed opening '@ROOT@/php_rs_ob_inc/ok/missing.php' for inclusion (include_path='.:') in Standard input code on line 33
bool(false)
-- include ok --
IN
int(1)
-- include_once ok --
bool(true)
-- include_once bad --

Warning: include_once(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 39

Warning: include_once(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 39

Warning: include_once(): Failed opening '@ROOT@/php_rs_ob_inc/bad/out.php' for inclusion (include_path='.:') in Standard input code on line 39
bool(false)

Warning: include_once(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 40

Warning: include_once(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 40

Warning: include_once(): Failed opening '@ROOT@/php_rs_ob_inc/bad/out.php' for inclusion (include_path='.:') in Standard input code on line 40
bool(false)
-- file bad --

Warning: include(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 42

Warning: include(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 42

Warning: include(): Failed opening 'file://@ROOT@/php_rs_ob_inc/bad/out.php' for inclusion (include_path='.:') in Standard input code on line 42
bool(false)
-- file missing --

Warning: include(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/missing.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 44

Warning: include(file://@ROOT@/php_rs_ob_inc/bad/missing.php): Failed to open stream: Operation not permitted in Standard input code on line 44

Warning: include(): Failed opening 'file://@ROOT@/php_rs_ob_inc/bad/missing.php' for inclusion (include_path='.:') in Standard input code on line 44
bool(false)
-- file ok --
IN2
int(1)
-- rel --

Warning: include(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 49

Warning: include(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 49

Warning: include(): Failed opening '../bad/out.php' for inclusion (include_path='.:') in Standard input code on line 49
bool(false)
-- rel missing --

Warning: include(): open_basedir restriction in effect. File(../bad/missing.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 51

Warning: include(../bad/missing.php): Failed to open stream: Operation not permitted in Standard input code on line 51

Warning: include(): Failed opening '../bad/missing.php' for inclusion (include_path='.:') in Standard input code on line 51
bool(false)
-- require --

Warning: require(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_inc/bad/out.php) is not within the allowed path(s): (@ROOT@/php_rs_ob_inc/ok) in Standard input code on line 54

Warning: require(@ROOT@/php_rs_ob_inc/bad/out.php): Failed to open stream: Operation not permitted in Standard input code on line 54
caught
"#.as_bytes(), 0);
}

#[test]
fn open_basedir_paths() {
    super::Case::new("fs/open_basedir_paths.php", r#"<?php
// open_basedir reports expanded paths for link targets, drops glob matches
// silently, and checks error_log at ini_set()/error_log() time.
$base = getcwd() . "/php_rs_ob_paths";
@mkdir("$base/ok", 0777, true);
@mkdir("$base/bad", 0777, true);
ini_set('open_basedir', "$base/ok");

var_dump(symlink("$base/bad/bad.txt", "$base/ok/s1.txt"));
var_dump(link("$base/bad/bad.txt", "$base/ok/l1.txt"));

var_dump(glob("$base/*"));
var_dump(glob("$base/bad/*"));

var_dump(opendir("$base/bad"));
var_dump(scandir("$base/bad"));

var_dump(ini_set('error_log', 'syslog'));
var_dump(ini_set('error_log', "$base/bad/bad.txt"));
var_dump(error_log("x", 3, "$base/bad/bad.txt"));

@rmdir("$base/ok");
@rmdir("$base/bad");
@rmdir($base);
"#)
        .check(r#"
Warning: symlink(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_paths/bad/bad.txt) is not within the allowed path(s): (@ROOT@/php_rs_ob_paths/ok) in Standard input code on line 9
bool(false)

Warning: link(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_paths/bad/bad.txt) is not within the allowed path(s): (@ROOT@/php_rs_ob_paths/ok) in Standard input code on line 10
bool(false)
array(1) {
  [0]=>
  string(@LEN19@) "@ROOT@/php_rs_ob_paths/ok"
}
array(0) {
}

Warning: opendir(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_paths/bad) is not within the allowed path(s): (@ROOT@/php_rs_ob_paths/ok) in Standard input code on line 15

Warning: opendir(@ROOT@/php_rs_ob_paths/bad): Failed to open directory: Operation not permitted in Standard input code on line 15
bool(false)

Warning: scandir(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_paths/bad) is not within the allowed path(s): (@ROOT@/php_rs_ob_paths/ok) in Standard input code on line 16

Warning: scandir(@ROOT@/php_rs_ob_paths/bad): Failed to open directory: Operation not permitted in Standard input code on line 16

Warning: scandir(): (errno 1): Operation not permitted in Standard input code on line 16
bool(false)
string(0) ""

Warning: ini_set(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_paths/bad/bad.txt) is not within the allowed path(s): (@ROOT@/php_rs_ob_paths/ok) in Standard input code on line 19
bool(false)

Warning: error_log(): open_basedir restriction in effect. File(@ROOT@/php_rs_ob_paths/bad/bad.txt) is not within the allowed path(s): (@ROOT@/php_rs_ob_paths/ok) in Standard input code on line 20

Warning: error_log(@ROOT@/php_rs_ob_paths/bad/bad.txt): Failed to open stream: Operation not permitted in Standard input code on line 20
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn path() {
    super::Case::new("fs/path.php", r#"<?php
function show($l, $v) {
    // the probe dir is unique per run; mask it so both runs compare equal
    global $d;
    if (is_string($d) && is_string($v)) { $v = str_replace($d, 'PROBE', $v); }
    echo $l, " => "; var_export($v); echo "\n";
}

foreach ([
    ["a/b/c.php", ""],
    ["a/b/", ""],
    ["a/b", "b"],
    ["a/b/", "b"],
    ["a/bb", "b"],
    ["c.php", ".php"],
    ["c.php", "php"],
    ["", ""],
    ["/", ""],
    ["///", ""],
    [".", ""],
    ["..", ""],
    ["file.tar.gz", ".gz"],
    ["abc", "bc"],
    ["abc", "abc"],
    ["abc", "xabc"],
    ["a//b//c", ""],
    ["//a", ""],
    ["a/b/c.php", "c.php"],
    [".php", ".php"],
    ["a.php.php", ".php"],
    ["a/b/c.php", ".PHP"],
] as [$p, $s]) {
    show("b[$p|$s]", basename($p, $s));
}

foreach (["a/b/c", "a/b/c/", "a", "/", "", "a/b", "..", ".", "///", "a//b", "/foo/bar", "foo", "a/b/c/d"] as $p) {
    echo "d[$p]";
    foreach ([1, 2, 3, 10] as $n) { echo " $n=", var_export(dirname($p, $n), true); }
    echo "\n";
}
foreach ([0, -1] as $n) {
    try { dirname("a/b/c", $n); } catch (ValueError $e) { echo "levels $n: ", $e->getMessage(), "\n"; }
}

foreach (["a/b/c.php", "a/b/c", "c.php", "/a/b/", "", ".", "..", "a/b/c.tar.gz", "/foo", "a/b/.hidden", "a/b/c.", ".gitignore", "a/b/c.php/", "/", "a/b/.", "noext", "///a///b"] as $p) {
    echo "pi[$p] "; var_export(pathinfo($p)); echo "\n";
}
echo "flag d: "; var_export(pathinfo("a/b/c.php", PATHINFO_DIRNAME)); echo "\n";
echo "flag be: "; var_export(pathinfo("a/b/c.php", PATHINFO_BASENAME | PATHINFO_EXTENSION)); echo "\n";
echo "flag 0: "; var_export(pathinfo("a/b/c.php", 0)); echo "\n";
echo "flag f: "; var_export(pathinfo("a/b/c.php", PATHINFO_FILENAME)); echo "\n";
echo "flag e: "; var_export(pathinfo("a/b/c", PATHINFO_EXTENSION)); echo "\n";
echo "flag dot: "; var_export(pathinfo(".gitignore", PATHINFO_EXTENSION)); echo "\n";

$d = sys_get_temp_dir() . "/fsprobe_path_" . getmypid() . "_" . mt_rand();
@mkdir($d);
file_put_contents("$d/f.txt", "hi");
chdir($d);
show("rel", realpath("f.txt"));
show("dot", realpath("./f.txt"));
show("miss", realpath("nope"));
show("empty", realpath("") === realpath("."));
show("here", realpath(".") === getcwd());
show("up", realpath("..") === dirname(getcwd()));
show("root", realpath("/"));
show("trail", realpath("f.txt/"));
symlink("f.txt", "$d/rel");
show("link", realpath("$d/rel") === realpath("$d/f.txt"));
symlink("$d/missing", "$d/dang");
show("dang", realpath("$d/dang"));
@unlink("$d/rel"); @unlink("$d/dang"); @unlink("$d/f.txt"); @rmdir($d);
"#)
        .check(r#"b[a/b/c.php|] => 'c.php'
b[a/b/|] => 'b'
b[a/b|b] => 'b'
b[a/b/|b] => 'b'
b[a/bb|b] => 'b'
b[c.php|.php] => 'c'
b[c.php|php] => 'c.'
b[|] => ''
b[/|] => ''
b[///|] => ''
b[.|] => '.'
b[..|] => '..'
b[file.tar.gz|.gz] => 'file.tar'
b[abc|bc] => 'a'
b[abc|abc] => 'abc'
b[abc|xabc] => 'abc'
b[a//b//c|] => 'c'
b[//a|] => 'a'
b[a/b/c.php|c.php] => 'c.php'
b[.php|.php] => '.php'
b[a.php.php|.php] => 'a.php'
b[a/b/c.php|.PHP] => 'c.php'
d[a/b/c] 1='a/b' 2='a' 3='.' 10='.'
d[a/b/c/] 1='a/b' 2='a' 3='.' 10='.'
d[a] 1='.' 2='.' 3='.' 10='.'
d[/] 1='/' 2='/' 3='/' 10='/'
d[] 1='' 2='' 3='' 10=''
d[a/b] 1='a' 2='.' 3='.' 10='.'
d[..] 1='.' 2='.' 3='.' 10='.'
d[.] 1='.' 2='.' 3='.' 10='.'
d[///] 1='/' 2='/' 3='/' 10='/'
d[a//b] 1='a' 2='.' 3='.' 10='.'
d[/foo/bar] 1='/foo' 2='/' 3='/' 10='/'
d[foo] 1='.' 2='.' 3='.' 10='.'
d[a/b/c/d] 1='a/b/c' 2='a/b' 3='a' 10='.'
levels 0: dirname(): Argument #2 ($levels) must be greater than or equal to 1
levels -1: dirname(): Argument #2 ($levels) must be greater than or equal to 1
pi[a/b/c.php] array (
  'dirname' => 'a/b',
  'basename' => 'c.php',
  'extension' => 'php',
  'filename' => 'c',
)
pi[a/b/c] array (
  'dirname' => 'a/b',
  'basename' => 'c',
  'filename' => 'c',
)
pi[c.php] array (
  'dirname' => '.',
  'basename' => 'c.php',
  'extension' => 'php',
  'filename' => 'c',
)
pi[/a/b/] array (
  'dirname' => '/a',
  'basename' => 'b',
  'filename' => 'b',
)
pi[] array (
  'basename' => '',
  'filename' => '',
)
pi[.] array (
  'dirname' => '.',
  'basename' => '.',
  'extension' => '',
  'filename' => '',
)
pi[..] array (
  'dirname' => '.',
  'basename' => '..',
  'extension' => '',
  'filename' => '.',
)
pi[a/b/c.tar.gz] array (
  'dirname' => 'a/b',
  'basename' => 'c.tar.gz',
  'extension' => 'gz',
  'filename' => 'c.tar',
)
pi[/foo] array (
  'dirname' => '/',
  'basename' => 'foo',
  'filename' => 'foo',
)
pi[a/b/.hidden] array (
  'dirname' => 'a/b',
  'basename' => '.hidden',
  'extension' => 'hidden',
  'filename' => '',
)
pi[a/b/c.] array (
  'dirname' => 'a/b',
  'basename' => 'c.',
  'extension' => '',
  'filename' => 'c',
)
pi[.gitignore] array (
  'dirname' => '.',
  'basename' => '.gitignore',
  'extension' => 'gitignore',
  'filename' => '',
)
pi[a/b/c.php/] array (
  'dirname' => 'a/b',
  'basename' => 'c.php',
  'extension' => 'php',
  'filename' => 'c',
)
pi[/] array (
  'dirname' => '/',
  'basename' => '',
  'filename' => '',
)
pi[a/b/.] array (
  'dirname' => 'a/b',
  'basename' => '.',
  'extension' => '',
  'filename' => '',
)
pi[noext] array (
  'dirname' => '.',
  'basename' => 'noext',
  'filename' => 'noext',
)
pi[///a///b] array (
  'dirname' => '///a',
  'basename' => 'b',
  'filename' => 'b',
)
flag d: 'a/b'
flag be: 'c.php'
flag 0: ''
flag f: 'c'
flag e: ''
flag dot: 'gitignore'
rel => 'PROBE/f.txt'
dot => 'PROBE/f.txt'
miss => false
empty => true
here => true
up => true
root => '/'
trail => false
link => true
dang => false
"#.as_bytes(), 0);
}

#[test]
fn spl_realpath_empty() {
    super::Case::new(
        "fs/spl_realpath_empty.php",
        r#"<?php
// VCWD_REALPATH("") is the cwd (virtual_cwd.c:virtual_realpath), which
// SplFileInfo::getRealPath() inherits (spl_directory.c:1288)
$i = new SplFileInfo('');
var_dump($i->getRealPath());
"#,
    )
    .check(b"string(@LEN0@) \"@ROOT@\"\n", 0);
}
