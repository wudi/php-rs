#[test]
fn backtick() {
    super::Case::new("exec/backtick.php", r#"<?php
var_dump(`echo hi`);
var_dump(`true`);
"#)
        .check(r#"
Deprecated: The backtick (`) operator is deprecated, use shell_exec() instead in Standard input code on line 2

Deprecated: The backtick (`) operator is deprecated, use shell_exec() instead in Standard input code on line 3
string(3) "hi
"
NULL
"#.as_bytes(), 0);
}

#[test]
fn child_cwd() {
    super::Case::new(
        "exec/child_cwd.php",
        r#"<?php
$cwd = getcwd();
$dir = tempnam(sys_get_temp_dir(), 'child_cwd_');
unlink($dir);
mkdir($dir);
try {
    chdir($dir);
    var_dump(trim(shell_exec('pwd -P')) === getcwd());
    var_dump(exec('pwd -P') === getcwd());

    $process = proc_open(['pwd', '-P'], [1 => ['pipe', 'w']], $pipes);
    var_dump(trim(stream_get_contents($pipes[1])) === getcwd());
    fclose($pipes[1]);
    var_dump(proc_close($process));
} finally {
    chdir($cwd);
    rmdir($dir);
}
"#,
    )
    .check(b"bool(true)\nbool(true)\nbool(true)\nint(0)\n", 0);
}

#[test]
fn escapeshellarg() {
    super::Case::new(
        "exec/escapeshellarg.php",
        r#"<?php
var_dump(escapeshellarg("it's"));
var_dump(escapeshellarg("a b"));
var_dump(escapeshellarg(""));
var_dump(escapeshellarg("é"));
var_dump(bin2hex(escapeshellarg("\x80")));
var_dump(exec("echo " . escapeshellarg("a'b c")));
"#,
    )
    .check(
        r#"string(9) "'it'\''s'"
string(5) "'a b'"
string(2) "''"
string(4) "'é'"
string(4) "2727"
string(5) "a'b c"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn escapeshellcmd() {
    super::Case::new(
        "exec/escapeshellcmd.php",
        r#"<?php
var_dump(bin2hex(escapeshellcmd("a;b`c")));
var_dump(bin2hex(escapeshellcmd('a"b"c"d')));
var_dump(bin2hex(escapeshellcmd("''''")));
var_dump(bin2hex(escapeshellcmd('"""')));
var_dump(bin2hex(escapeshellcmd("x'y\"z")));
var_dump(bin2hex(escapeshellcmd("\xC3")));
var_dump(bin2hex(escapeshellcmd("a\\$b c*d")));
"#,
    )
    .check(
        r#"string(14) "615c3b625c6063"
string(16) "61226222635c2264"
string(8) "27272727"
string(8) "22225c22"
string(14) "785c27795c227a"
string(0) ""

Warning: Undefined variable $b in Standard input code on line 8
string(0) ""
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn exec_basic() {
    super::Case::new("exec/exec_basic.php", r#"<?php
var_dump(exec("echo hi"));
var_dump(exec("printf 'x  \ty  '"));
var_dump(exec("true"));
$c = null;
var_dump(exec("exit 3", $o, $c));
var_dump($c);
var_dump(exec("printf 'no-newline'"));
"#)
        .check(b"string(2) \"hi\"\nstring(5) \"x  \ty\"\nstring(0) \"\"\nstring(0) \"\"\nint(3)\nstring(10) \"no-newline\"\n", 0);
}

#[test]
fn exec_output() {
    super::Case::new(
        "exec/exec_output.php",
        r#"<?php
$o = "scalar";
var_dump(exec("printf 'a\nb\n'", $o));
var_dump($o);
$o2 = [0 => "keep"];
exec("printf 'x\n\ny\n\n'", $o2);
var_dump($o2);
"#,
    )
    .check(
        r#"string(1) "b"
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
}
array(5) {
  [0]=>
  string(4) "keep"
  [1]=>
  string(1) "x"
  [2]=>
  string(0) ""
  [3]=>
  string(1) "y"
  [4]=>
  string(0) ""
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fopen_cloexec() {
    super::Case::new(
        "exec/fopen_cloexec.php",
        r#"<?php
$path = tempnam(sys_get_temp_dir(), 'cloexec_');
$lock = fopen($path, 'ce');
flock($lock, LOCK_EX);

$process = proc_open([PHP_BINARY, '-n', '-r', 'fgets(STDIN);'], [0 => ['pipe', 'r']], $pipes);
fclose($lock);

$other = fopen($path, 'c');
var_dump(flock($other, LOCK_EX | LOCK_NB));
fclose($other);

fclose($pipes[0]);
var_dump(proc_close($process));
unlink($path);
"#,
    )
    .with_script()
    .check(b"bool(true)\nint(0)\n", 0);
}

#[test]
fn popen_errors() {
    super::Case::new(
        "exec/popen_errors.php",
        r#"<?php
// mode validation (file.c:800) and the pclose() stream check.
foreach (["x", "rw", "r+", "R"] as $m) {
    try {
        var_dump(popen("echo hi", $m));
    } catch (ValueError $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

// one 'b' is stripped before the C library sees the mode
$h = popen("echo hi", "rb");
var_dump(fgets($h));
var_dump(pclose($h));

// pclose() on a handle that is already closed
$h = popen("echo hi", "r");
var_dump(fgets($h));
var_dump(pclose($h));
try {
    var_dump(pclose($h));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

$h = popen("echo hi", "r");
fclose($h);
try {
    var_dump(pclose($h));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// pclose() accepts any open stream; a non-stream resource is a TypeError
$f = fopen("php://memory", "r");
var_dump(pclose($f));
$p = proc_open("true", [], $pipes);
try {
    var_dump(pclose($p));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    var_dump(pclose(1));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// fclose() on a popen handle closes the pipe and reaps the child first
$h = popen("sleep 0.1; echo child-err >&2", "r");
fclose($h);
echo "after\n";
"#,
    )
    .check(
        r#"ValueError: popen(): Argument #2 ($mode) must be one of "r", "rb", "w", or "wb"
ValueError: popen(): Argument #2 ($mode) must be one of "r", "rb", "w", or "wb"
ValueError: popen(): Argument #2 ($mode) must be one of "r", "rb", "w", or "wb"
ValueError: popen(): Argument #2 ($mode) must be one of "r", "rb", "w", or "wb"
string(3) "hi
"
int(0)
string(3) "hi
"
int(0)
TypeError: pclose(): Argument #1 ($handle) must be an open stream resource
sh: line 0: echo: write error: Broken pipe
TypeError: pclose(): Argument #1 ($handle) must be an open stream resource
int(0)
TypeError: pclose(): Argument #1 ($handle) must be an open stream resource
TypeError: pclose(): Argument #1 ($handle) must be of type resource, int given
child-err
after
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn popen_read() {
    super::Case::new(
        "exec/popen_read.php",
        r#"<?php
// popen() read mode: the handle is a normal stream resource (file.c:774).
var_dump(function_exists("popen"), function_exists("pclose"));

$h = popen("echo hi", "r");
var_dump($h);
var_dump(fgets($h));
var_dump(feof($h));
var_dump(fgets($h));
var_dump(feof($h));
var_dump(pclose($h));

$h = popen("printf 'a\nb\nc\n'", "r");
var_dump(stream_get_contents($h));
var_dump(pclose($h));

// pclose() reports WEXITSTATUS (plain_wrapper.c:535)
$h = popen("exit 3", "r");
var_dump(pclose($h));

$h = popen("nonexistentcmd_php_rs", "r");
var_dump(stream_get_contents($h));
var_dump(pclose($h));
"#,
    )
    .check(
        r#"bool(true)
bool(true)
resource(4) of type (stream)
string(3) "hi
"
bool(false)
bool(false)
bool(true)
int(0)
string(6) "a
b
c
"
int(0)
int(3)
sh: nonexistentcmd_php_rs: command not found
string(0) ""
int(127)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn popen_write() {
    super::Case::new(
        "exec/popen_write.php",
        r#"<?php
// popen() write mode: the child inherits stdout, only stdin is a pipe.
$h = popen("cat", "w");
var_dump(fwrite($h, "written\n"));
var_dump(fflush($h));
var_dump(pclose($h));

$h = popen("cat > /dev/null", "w");
var_dump(fwrite($h, "discarded\n"));
var_dump(pclose($h));
"#,
    )
    .with_script()
    .check(b"int(8)\nbool(true)\nwritten\nint(0)\nint(10)\nint(0)\n", 0);
}

#[test]
fn proc_desc() {
    super::Case::new("exec/proc_desc.php", r#"<?php
// proc_open descriptor specs beyond pipe/file/redirect: null, socket, pty.

// ["null"]: child fd on /dev/null, no $pipes entry (parent has no end)
$p = proc_open('cat', [0 => ['null'], 1 => ['pipe','w']], $pipes);
var_dump(array_keys($pipes));
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// ["null"] stdout discards the child's output
$p = proc_open('echo x', [1 => ['null']], $pipes);
var_dump(array_keys($pipes));
var_dump(proc_close($p));

// ["socket"]: one socketpair per fd; parent end is readable and writable.
// cat echoes what arrives on its stdin (pair A) to its stdout (pair B).
$p = proc_open('cat', [0 => ['socket'], 1 => ['socket']], $pipes);
var_dump(array_map('get_resource_type', $pipes));
var_dump(fwrite($pipes[0], "sock data"));
fclose($pipes[0]);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// ["pty"]: one pty for the call; every fd's parent end is a dup of the same
// master, so the child's output (ONLCR) and the line-discipline echo of input
// written to any fd come back on all of them.
$p = proc_open('echo hi; exit 7', [0 => ['pty'], 1 => ['pty'], 2 => ['pty']], $pipes);
var_dump(count($pipes));
var_dump(array_map('get_resource_type', $pipes));
var_dump(stream_get_contents($pipes[1]));
var_dump(stream_get_contents($pipes[2]));
var_dump(proc_close($p));

// writing to the pty master is echoed by the terminal (ECHO) onto every fd
$p = proc_open('sleep 30', [0 => ['pty'], 1 => ['pty'], 2 => ['pty']], $pipes);
var_dump(fwrite($pipes[0], "x\n"));
$buf = '';
for ($i = 0; $i < 40; $i++) {
    $c = fread($pipes[1], 64);
    if ($c !== false && $c !== '') {
        $buf .= $c;
        if (str_contains($buf, "\n")) break;
    }
    usleep(50000);
}
var_dump($buf);
// no proc_get_status here: it would reap the SIGTERM without caching it, and
// proc_close would then return -1 (proc_open.c waitpid_cached)
proc_terminate($p);
var_dump(proc_close($p));

// mixed: pipe stdin, pty stdout
$p = proc_open('cat', [0 => ['pipe','r'], 1 => ['pty']], $pipes);
var_dump(array_keys($pipes));
var_dump(fwrite($pipes[0], "mix\n"));
fclose($pipes[0]);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// extra elements after the type are ignored
foreach (['null', 'socket', 'pty'] as $t) {
    $p = proc_open('echo a', [1 => [$t, 'extra']], $pipes);
    var_dump(get_resource_type($p));
    if (isset($pipes[1])) {
        stream_get_contents($pipes[1]);
        fclose($pipes[1]);
    }
    proc_close($p);
}

// unknown type
$p = proc_open('echo a', [1 => ['bogus']], $pipes);
var_dump($p);
"#)
        .with_script()
        .check(b"array(1) {\n  [0]=>\n  int(1)\n}\nstring(0) \"\"\nint(0)\narray(0) {\n}\nint(0)\narray(2) {\n  [0]=>\n  string(6) \"stream\"\n  [1]=>\n  string(6) \"stream\"\n}\nint(9)\nstring(9) \"sock data\"\nint(0)\nint(3)\narray(3) {\n  [0]=>\n  string(6) \"stream\"\n  [1]=>\n  string(6) \"stream\"\n  [2]=>\n  string(6) \"stream\"\n}\nstring(4) \"hi\r\n\"\nstring(0) \"\"\nint(7)\nint(2)\nstring(3) \"x\r\n\"\nint(15)\narray(2) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(1)\n}\nint(4)\nstring(5) \"mix\r\n\"\nint(0)\nstring(7) \"process\"\nstring(7) \"process\"\nstring(7) \"process\"\n\nWarning: proc_open(): bogus is not a valid descriptor spec/mode in @SCRIPT@ on line 75\nbool(false)\n", 0);
}

#[test]
fn proc_open() {
    super::Case::new(
        "exec/proc_open.php",
        r#"<?php
// basic pipes
$p = proc_open('cat', [0 => ['pipe','r'], 1 => ['pipe','w']], $pipes);
var_dump(get_resource_type($p));
var_dump(array_map('get_resource_type', $pipes));
fwrite($pipes[0], "hi\n");
fclose($pipes[0]);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));
var_dump(get_resource_type($p), is_resource($p));

// exit code 3, status before close
$p = proc_open('exit 3', [1 => ['pipe','w']], $pipes);
stream_get_contents($pipes[1]);
fclose($pipes[1]);
// wait until the child reaps: cached flips only after try_wait sees the exit
for ($i = 0; $i < 200; $i++) {
    $s = proc_get_status($p);
    if (!$s['running']) break;
    usleep(50000);
}
unset($s['pid']); var_dump($s);
$s = proc_get_status($p); unset($s['pid']); var_dump($s);
var_dump(proc_close($p));

// array command
$p = proc_open(['/bin/echo', 'hello world'], [1 => ['pipe','w']], $pipes);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
// poll: whether the echo has exited yet is otherwise a race with the parent
for ($i = 0; $i < 200; $i++) {
    $s = proc_get_status($p);
    if (!$s['running']) break;
    usleep(50000);
}
unset($s['pid']); var_dump($s);
proc_close($p);

// file descriptor
$fdp = __DIR__ . '/proc_fd.txt';
$fdw = fopen($fdp, 'w');
fwrite($fdw, "ab");
fclose($fdw);
$p = proc_open('cat', [0 => ['file', $fdp, 'r'], 1 => ['pipe','w']], $pipes);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// env and cwd
$p = proc_open('echo "$FOO:$HOME"', [1 => ['pipe','w']], $pipes, null, ['FOO' => 'bar']);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
proc_close($p);

// stderr pipe
$p = proc_open('echo e >&2', [2 => ['pipe','w']], $pipes);
var_dump(stream_get_contents($pipes[2]));
fclose($pipes[2]);
var_dump(proc_close($p));

// terminate: poll until the SIGTERM is delivered so the output does not
// depend on how fast the child is scheduled (the reference is flaky here)
$p = proc_open('sleep 30', [1 => ['pipe','w']], $pipes);
$s = proc_get_status($p); unset($s['pid']); var_dump($s);
var_dump(proc_terminate($p));
fclose($pipes[1]);
for ($i = 0; $i < 200; $i++) {
    $s = proc_get_status($p);
    if (!$s['running']) break;
    usleep(50000);
}
unset($s['pid']); var_dump($s);
var_dump(proc_close($p));

// errors
try { proc_open(["a\0b"], [], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { proc_open([''], [], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
"#,
    )
    .with_script()
    .fixture(
        "exec/proc_fd.txt",
        include_bytes!("../../../../tests/cases/exec/proc_fd.txt"),
    )
    .check(
        r#"string(7) "process"
array(2) {
  [0]=>
  string(6) "stream"
  [1]=>
  string(6) "stream"
}
string(3) "hi
"
int(0)
string(7) "Unknown"
bool(false)
array(8) {
  ["command"]=>
  string(6) "exit 3"
  ["cached"]=>
  bool(true)
  ["running"]=>
  bool(false)
  ["signaled"]=>
  bool(false)
  ["stopped"]=>
  bool(false)
  ["exitcode"]=>
  int(3)
  ["termsig"]=>
  int(0)
  ["stopsig"]=>
  int(0)
}
array(8) {
  ["command"]=>
  string(6) "exit 3"
  ["cached"]=>
  bool(true)
  ["running"]=>
  bool(false)
  ["signaled"]=>
  bool(false)
  ["stopped"]=>
  bool(false)
  ["exitcode"]=>
  int(3)
  ["termsig"]=>
  int(0)
  ["stopsig"]=>
  int(0)
}
int(3)
string(12) "hello world
"
array(8) {
  ["command"]=>
  string(9) "/bin/echo"
  ["cached"]=>
  bool(true)
  ["running"]=>
  bool(false)
  ["signaled"]=>
  bool(false)
  ["stopped"]=>
  bool(false)
  ["exitcode"]=>
  int(0)
  ["termsig"]=>
  int(0)
  ["stopsig"]=>
  int(0)
}
string(2) "ab"
int(0)
string(5) "bar:
"
string(2) "e
"
int(0)
array(8) {
  ["command"]=>
  string(8) "sleep 30"
  ["cached"]=>
  bool(false)
  ["running"]=>
  bool(true)
  ["signaled"]=>
  bool(false)
  ["stopped"]=>
  bool(false)
  ["exitcode"]=>
  int(-1)
  ["termsig"]=>
  int(0)
  ["stopsig"]=>
  int(0)
}
bool(true)
array(8) {
  ["command"]=>
  string(8) "sleep 30"
  ["cached"]=>
  bool(false)
  ["running"]=>
  bool(false)
  ["signaled"]=>
  bool(true)
  ["stopped"]=>
  bool(false)
  ["exitcode"]=>
  int(-1)
  ["termsig"]=>
  int(15)
  ["stopsig"]=>
  int(0)
}
int(-1)
Command array element 1 contains a null byte
First element must contain a non-empty program name
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn proc_open_empty_environment() {
    super::Case::new("exec/proc_open_empty_environment.php", r#"<?php
// proc_open converts values to strings, then omits empty values entirely.
putenv('PHP_RS_ENV_INHERITED=parent');
$code = 'foreach (["PHP_RS_ENV_INHERITED", "PHP_RS_ENV_EMPTY", "PHP_RS_ENV_NULL", "PHP_RS_ENV_FALSE", "PHP_RS_ENV_ZERO", "PHP_RS_ENV_TEXT"] as $name) { var_dump(getenv($name)); }';
$env = [
    'PHP_RS_ENV_INHERITED' => '',
    'PHP_RS_ENV_EMPTY' => '',
    'PHP_RS_ENV_NULL' => null,
    'PHP_RS_ENV_FALSE' => false,
    'PHP_RS_ENV_ZERO' => 0,
    'PHP_RS_ENV_TEXT' => 'value',
];
foreach ([
    [PHP_BINARY, '-n', '-r', $code],
    escapeshellarg(PHP_BINARY) . ' -n -r ' . escapeshellarg($code),
] as $command) {
    $process = proc_open($command, [1 => ['pipe', 'w']], $pipes, null, $env);
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($process));
}
// The explicit environment replaces inheritance without changing the parent.
var_dump(getenv('PHP_RS_ENV_INHERITED'));

// Symfony Process passes complete environment entries as a list.
$command = [PHP_BINARY, '-n', '-r', 'var_dump(getenv("PHP_RS_ENV_TEXT"), getenv("PHP_RS_ENV_EMPTY"), getenv("PHP_RS_ENV_ZERO"));'];
$env = ['PHP_RS_ENV_TEXT=value=with=equals', 'PHP_RS_ENV_EMPTY=', '' => 'PHP_RS_ENV_ZERO=0'];
$process = proc_open($command, [1 => ['pipe', 'w']], $pipes, null, $env);
echo stream_get_contents($pipes[1]);
fclose($pipes[1]);
var_dump(proc_close($process));
"#)
        .with_script()
        .check(r#"bool(false)
bool(false)
bool(false)
bool(false)
string(1) "0"
string(5) "value"
int(0)
bool(false)
bool(false)
bool(false)
bool(false)
string(1) "0"
string(5) "value"
int(0)
string(6) "parent"
string(17) "value=with=equals"
string(0) ""
string(1) "0"
int(0)
"#.as_bytes(), 0);
}

#[test]
fn proc_redirect() {
    super::Case::new("exec/proc_redirect.php", r#"<?php
// proc_open ["redirect", fd] descriptor specs

// redirect stderr to stdout's pipe
$p = proc_open('echo out; echo err 1>&2', [1 => ['pipe','w'], 2 => ['redirect', 1]], $pipes);
echo stream_get_contents($pipes[1]);
echo 'pipes2: ', gettype($pipes[2] ?? null), "\n";
proc_close($p);

// forward reference: the redirect target is parsed after the redirect itself
$p = proc_open('echo fwd', [1 => ['redirect', 2], 2 => ['pipe','w']], $pipes);
var_dump(is_resource($p));
if (is_resource($p)) { echo stream_get_contents($pipes[2]); proc_close($p); }

// redirect to a non-stdio fd that exists in the spec
$p = proc_open('echo x', [3 => ['pipe','w'], 4 => ['redirect', 3]], $pipes);
var_dump(is_resource($p));
if (is_resource($p)) proc_close($p);

// redirect to a target not in the spec and outside 0-2: warning + false
$p = proc_open('echo x', [1 => ['pipe','w'], 2 => ['redirect', 9]], $pipes);
var_dump($p);

// stderr redirected to a file, append mode
// per-run path: a fixed name collides when the suite runs this case twice at once
$f = tempnam(sys_get_temp_dir(), 'proc_redir');
$w = fopen($f, 'w'); fwrite($w, "start\n"); fclose($w);
$p = proc_open('sh -c "echo appended 1>&2"', [2 => ['file', $f, 'a']], $pipes);
proc_close($p);
$r = fopen($f, 'r'); echo stream_get_contents($r); fclose($r);
unlink($f);

// non-int target
try { proc_open('echo x', [1 => ['redirect', '1']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
// missing target
try { proc_open('echo x', [1 => ['redirect']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// missing parameters for other descriptor types
try { proc_open('echo x', [1 => ['pipe']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { proc_open('echo x', [1 => ['file']], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
"#)
        .check(r#"out
err
pipes2: NULL
bool(true)
fwd
bool(true)
x

Warning: proc_open(): Redirection target 9 not found in Standard input code on line 21
bool(false)
start
appended
Redirection target must be of type int, string given
Missing redirection target
Missing mode parameter for 'pipe'
Missing file name parameter for 'file'
"#.as_bytes(), 0);
}

#[test]
fn shell_exec() {
    super::Case::new(
        "exec/shell_exec.php",
        r#"<?php
var_dump(shell_exec("echo hi"));
var_dump(shell_exec("true"));
var_dump(shell_exec("printf \"\""));
var_dump(shell_exec("printf 'a\nb'"));
"#,
    )
    .check(b"string(3) \"hi\n\"\nNULL\nNULL\nstring(3) \"a\nb\"\n", 0);
}

#[test]
fn system_passthru() {
    super::Case::new(
        "exec/system_passthru.php",
        r#"<?php
$l = system("echo one; echo two", $c);
var_dump($l, $c);
$r = passthru("printf 'raw\nout\n'", $c2);
var_dump($r, $c2);
$l2 = system("nonexistentcmdxyz 2>/dev/null", $c3);
var_dump($l2, $c3);
"#,
    )
    .check(
        b"one\ntwo\nstring(3) \"two\"\nint(0)\nraw\nout\nNULL\nint(0)\nstring(0) \"\"\nint(127)\n",
        0,
    );
}

#[test]
fn timeout_disabled() {
    super::Case::new(
        "exec/timeout_disabled.php",
        r#"<?php
// max_execution_time: set_time_limit(0) means unlimited and also resets the
// clock, so a script that outlives its old deadline still finishes
// (main.c:OnUpdateTimeout).
set_time_limit(1);
$t = microtime(true);
while (microtime(true) - $t < 0.2);
set_time_limit(0);
var_dump(ini_get('max_execution_time'));
$t = microtime(true);
while (microtime(true) - $t < 1.5);
echo "survived\n";
"#,
    )
    .check(b"string(1) \"0\"\nsurvived\n", 0);
}

#[test]
fn timeout_fused_loop() {
    super::Case::new(
        "exec/timeout_fused_loop.php",
        r#"<?php
// Warm the function before arming the timer. Keep the comparison and body
// on the same source line because the diagnostic can arrive at either.
function timedArrayLoop($count, $values) {
    $total = 0;
    for ($i = 0; $i < $count; ++$i) { $total += $values[$i & 1]; }
    return $total;
}
for ($i = 0; $i < 40; ++$i) {
    if (timedArrayLoop(40, [1, 2]) !== 60) {
        throw new LogicException('Unexpected warmup result');
    }
}
set_time_limit(1);
echo "armed\n";
echo timedArrayLoop(1_000_000_000, [1, 2]), "\n";
"#,
    )
    .check(
        r#"armed

Fatal error: Maximum execution time of 1 second exceeded in Standard input code on line 6
Stack trace:
#0 Standard input code(16): timedArrayLoop(1000000000, Array)
#1 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn timeout_reset() {
    super::Case::new(
        "exec/timeout_reset.php",
        r#"<?php
set_time_limit(1);
ini_set('max_execution_time', '3');
$end = hrtime(true) + 1_200_000_000;
while (hrtime(true) < $end) {
}
echo ini_get('max_execution_time'), " seconds\n";
"#,
    )
    .check(b"3 seconds\n", 0);
}

#[test]
fn timeout_shutdown_twice() {
    super::Case::new(
        "exec/timeout_shutdown_twice.php",
        r#"<?php
// max_execution_time + hard_timeout: the shutdown function still runs after
// the fatal, under the timer the handler re-armed, so a loop there expires
// again and prints the message a second time (tests/lang/045.phpt). The
// second message points at the shutdown function's own line.
set_time_limit(1);
register_shutdown_function(function () {
    echo "in shutdown\n";
    while (true);
});
while (true);
"#,
    )
    .check(
        r#"
Fatal error: Maximum execution time of 1 second exceeded in Standard input code on line 11
Stack trace:
#0 {main}
in shutdown

Fatal error: Maximum execution time of 1 second exceeded in Standard input code on line 9
Stack trace:
#0 [internal function]: {closure:Standard input code:7}()
#1 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn timeout_soft() {
    super::Case::new(
        "exec/timeout_soft.php",
        r#"<?php
// max_execution_time: set_time_limit(1) arms the timer, and a userland loop
// observes it at the op the interpreter was about to run
// (execute_API.c:timeout).
set_time_limit(1);
echo "armed\n";
while (true);
"#,
    )
    .check(
        r#"armed

Fatal error: Maximum execution time of 1 second exceeded in Standard input code on line 7
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn timeout_unaffected() {
    super::Case::new("exec/timeout_unaffected.php", r#"<?php
// max_execution_time: a script that finishes inside the limit never sees the
// timer, and set_time_limit() then reports the new value through ini_get()
$t = microtime(true);
$n = 0;
while (microtime(true) - $t < 0.05) {
    $n++;
}
var_dump($n > 0);
var_dump(set_time_limit(2));
var_dump(ini_get('max_execution_time'));
var_dump(set_time_limit(-1));
var_dump(ini_get('max_execution_time'));
var_dump(set_time_limit('3'));
var_dump(ini_get('max_execution_time'));
echo "done\n";
"#)
        .check(b"bool(true)\nbool(true)\nstring(1) \"2\"\nbool(true)\nstring(2) \"-1\"\nbool(true)\nstring(1) \"3\"\ndone\n", 0);
}

#[test]
fn usleep_signal() {
    super::Case::new(
        "exec/usleep_signal.php",
        r#"<?php
// requires: pcntl
pcntl_async_signals(true);
pcntl_signal(SIGALRM, static fn () => throw new RuntimeException('interrupted'));
pcntl_alarm(1);
$start = hrtime(true);
try {
    usleep(5_000_000);
} catch (RuntimeException $error) {
    echo $error->getMessage(), "\n";
    var_dump(hrtime(true) - $start < 3_000_000_000);
} finally {
    pcntl_alarm(0);
}
"#,
    )
    .check(b"interrupted\nbool(true)\n", 0);
}

#[test]
fn value_errors() {
    super::Case::new(
        "exec/value_errors.php",
        r#"<?php
foreach (['exec', 'system', 'passthru', 'shell_exec'] as $f) {
    try { $f(""); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
    try { $f("a\x00b"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
foreach (['escapeshellarg', 'escapeshellcmd'] as $f) {
    try { $f("a\x00b"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
"#,
    )
    .check(
        r#"exec(): Argument #1 ($command) must not be empty
exec(): Argument #1 ($command) must not contain any null bytes
system(): Argument #1 ($command) must not be empty
system(): Argument #1 ($command) must not contain any null bytes
passthru(): Argument #1 ($command) must not be empty
passthru(): Argument #1 ($command) must not contain any null bytes
shell_exec(): Argument #1 ($command) must not be empty
shell_exec(): Argument #1 ($command) must not contain any null bytes
escapeshellarg(): Argument #1 ($arg) must not contain any null bytes
escapeshellcmd(): Argument #1 ($command) must not contain any null bytes
"#
        .as_bytes(),
        0,
    );
}
