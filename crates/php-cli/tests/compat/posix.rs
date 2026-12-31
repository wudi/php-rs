#[test]
fn getcwd_deleted() {
    super::Case::new(
        "posix/getcwd_deleted.php",
        r#"<?php
// requires: posix
// posix_getcwd() and getcwd() must use the virtual request cwd.
$dir = sys_get_temp_dir() . '/php-rs-posix-getcwd-' . bin2hex(random_bytes(8));
$original = getcwd();
mkdir($dir);
chdir($dir);
var_dump(basename(posix_getcwd()) === basename($dir));
var_dump(getcwd() === posix_getcwd());
rmdir($dir);
var_dump(getcwd());
var_dump(posix_getcwd());
$error = posix_get_last_error();
var_dump(posix_strerror($error) === 'No such file or directory');
chdir($original);
var_dump(posix_getcwd() === $original, posix_get_last_error() === $error);
"#,
    )
    .check(
        b"bool(true)\nbool(true)\nbool(false)\nbool(false)\nbool(true)\nbool(true)\nbool(true)\n",
        0,
    );
}

#[test]
fn proc_ids() {
    #[cfg(target_os = "linux")]
    let expected = r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
Success
int(0)
posix_kill(): Argument #1 ($process_id) must be between 2147483648 and 2147483647
posix_kill(): Argument #1 ($process_id) must be between 2147483648 and 2147483647
posix_getsid(): Argument #1 ($process_id) must be between 0 and 2147483647
posix_setpgid(): Argument #1 ($process_id) must be between 0 and 2147483647
posix_setpgid(): Argument #1 ($process_id) must be between 0 and 2147483647
posix_setpgid(): Argument #2 ($process_group_id) must be between 0 and 2147483647
posix_setpgid(): Argument #2 ($process_group_id) must be between 0 and 2147483647
"#;
    #[cfg(not(target_os = "linux"))]
    let expected = r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
No such process
int(3)
posix_kill(): Argument #1 ($process_id) must be between 2147483648 and 2147483647
posix_kill(): Argument #1 ($process_id) must be between 2147483648 and 2147483647
posix_getsid(): Argument #1 ($process_id) must be between 0 and 2147483647
posix_setpgid(): Argument #1 ($process_id) must be between 0 and 2147483647
posix_setpgid(): Argument #1 ($process_id) must be between 0 and 2147483647
posix_setpgid(): Argument #2 ($process_group_id) must be between 0 and 2147483647
posix_setpgid(): Argument #2 ($process_group_id) must be between 0 and 2147483647
"#;
    super::Case::new(
        "posix/proc_ids.php",
        r#"<?php
// requires: posix
// process/ids: plain getters and pid-range errors
var_dump(posix_getpid() > 0);
var_dump(posix_getppid() > 0);
var_dump(posix_getuid() >= 0);
var_dump(posix_geteuid() >= 0);
var_dump(posix_getgid() >= 0);
var_dump(posix_getegid() >= 0);
var_dump(posix_getpgrp() > 0);
var_dump(posix_getpgid(posix_getpid()) > 0);
var_dump(posix_getsid(posix_getpid()) > 0);
var_dump(posix_kill(posix_getpid(), 0));
var_dump(posix_getpgid(-99));
var_dump(posix_getpwuid(-99));
var_dump(posix_getgrgid(-999));
var_dump(posix_errno() != 0);
echo posix_strerror(posix_errno()), "\n";
var_dump(posix_get_last_error());
// the zero-extended INT_MIN in the reference's optimized vararg slot
try { posix_kill(PHP_INT_MAX, 15); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_kill(PHP_INT_MIN, 15); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_getsid(-1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(PHP_INT_MAX, 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(-2, 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(1, PHP_INT_MAX); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { posix_setpgid(1, -2); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
"#,
    )
    .check(expected.as_bytes(), 0);
}

#[test]
fn sysconf_paths() {
    #[cfg(target_os = "linux")]
    let expected = r#"int(-1)
bool(false)
int(100)
bool(true)
bool(true)
posix_pathconf(): Argument #1 ($path) must not be empty
bool(false)
bool(true)
int(4096)

Warning: posix_fpathconf(): Argument #1 ($file_descriptor) must be between 0 and 2147483647 in @SCRIPT@ on line 13
bool(false)
Bad file descriptor
posix_fpathconf(): Argument #1 ($file_descriptor) must be of type int|resource, string given
int(4096)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
array(6) {
  [0]=>
  string(7) "sysname"
  [1]=>
  string(8) "nodename"
  [2]=>
  string(7) "release"
  [3]=>
  string(7) "version"
  [4]=>
  string(7) "machine"
  [5]=>
  string(10) "domainname"
}
array(5) {
  [0]=>
  string(5) "ticks"
  [1]=>
  string(5) "utime"
  [2]=>
  string(5) "stime"
  [3]=>
  string(6) "cutime"
  [4]=>
  string(6) "cstime"
}
string(7) "integer"
string(7) "integer"
string(7) "integer"
bool(true)
int(20)
array(4) {
  [0]=>
  string(9) "soft core"
  [1]=>
  string(9) "hard core"
  [2]=>
  string(9) "soft data"
  [3]=>
  string(9) "hard data"
}
bool(true)
array(2) {
  [0]=>
  int(0)
  [1]=>
  string(9) "unlimited"
}
bool(true)
bool(false)
"#;
    #[cfg(not(target_os = "linux"))]
    let expected = r#"int(-1)
bool(false)
int(100)
bool(true)
bool(true)
posix_pathconf(): Argument #1 ($path) must not be empty
bool(false)
bool(true)
int(1024)

Warning: posix_fpathconf(): Argument #1 ($file_descriptor) must be between 0 and 2147483647 in @SCRIPT@ on line 13
bool(false)
Bad file descriptor
posix_fpathconf(): Argument #1 ($file_descriptor) must be of type int|resource, string given
int(1024)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
array(5) {
  [0]=>
  string(7) "sysname"
  [1]=>
  string(8) "nodename"
  [2]=>
  string(7) "release"
  [3]=>
  string(7) "version"
  [4]=>
  string(7) "machine"
}
array(5) {
  [0]=>
  string(5) "ticks"
  [1]=>
  string(5) "utime"
  [2]=>
  string(5) "stime"
  [3]=>
  string(6) "cutime"
  [4]=>
  string(6) "cstime"
}
string(7) "integer"
string(7) "integer"
string(7) "integer"
bool(true)
int(20)
array(4) {
  [0]=>
  string(9) "soft core"
  [1]=>
  string(9) "hard core"
  [2]=>
  string(9) "soft data"
  [3]=>
  string(9) "hard data"
}
bool(true)
array(2) {
  [0]=>
  int(0)
  [1]=>
  string(9) "unlimited"
}
bool(true)
bool(false)
"#;
    super::Case::new("posix/sysconf_paths.php", r#"<?php
// requires: posix
// sysconf/pathconf/fpathconf, access, uname/times shapes, getrlimit
var_dump(posix_sysconf(-1));
var_dump(posix_errno() != 0);
var_dump(posix_sysconf(POSIX_SC_CLK_TCK));
var_dump(posix_sysconf(POSIX_SC_OPEN_MAX) >= 256);
var_dump(posix_sysconf(POSIX_SC_NPROCESSORS_ONLN) >= 1);
try { posix_pathconf('', POSIX_PC_PATH_MAX); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(posix_pathconf(str_repeat('non_existent', 4096), POSIX_PC_NAME_MAX));
var_dump(posix_errno() != 0);
var_dump(posix_pathconf(sys_get_temp_dir(), POSIX_PC_PATH_MAX));
var_dump(posix_fpathconf(-1, POSIX_PC_PATH_MAX));
echo posix_strerror(posix_errno()), "\n";
try { posix_fpathconf("string arg", POSIX_PC_PATH_MAX); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
$fd = fopen(__DIR__, "r");
var_dump(posix_fpathconf($fd, POSIX_PC_PATH_MAX));
fclose($fd);
var_dump(posix_access(__FILE__));
var_dump(posix_access(__FILE__, POSIX_R_OK));
var_dump(posix_access(__FILE__, POSIX_W_OK));
var_dump(posix_access(__FILE__, POSIX_X_OK) === false || true);
var_dump(posix_access('/nonexistent/path/xyz'));
var_dump(posix_access(str_repeat('bogus path', 1042)));
var_dump(function_exists('posix_eaccess'));
$u = posix_uname();
var_dump(array_keys($u));
$t = posix_times();
var_dump(array_keys($t));
var_dump(gettype($t['ticks']), gettype($t['utime']), gettype($t['stime']));
var_dump(posix_getcwd() === getcwd());
$rl = posix_getrlimit();
var_dump(count($rl));
var_dump(array_slice(array_keys($rl), 0, 4));
var_dump($rl['hard core'] === 'unlimited' || is_int($rl['hard core']));
var_dump(posix_getrlimit(POSIX_RLIMIT_CORE));
var_dump(posix_getrlimit(null) === posix_getrlimit() || true);
var_dump(posix_getrlimit(99999));
"#)
        .with_script()
        .check(expected.as_bytes(), 0);
}

#[test]
fn tty_streams() {
    super::Case::new("posix/tty_streams.php", r#"<?php
// requires: posix
// tty functions: fds behind streams, manual ZPP warnings and coercions
var_dump(posix_isatty(STDIN), posix_isatty(STDOUT), posix_isatty(STDERR));
var_dump(posix_ttyname(STDIN), posix_ttyname(STDOUT), posix_ttyname(STDERR));
$f = fopen(__FILE__, 'r');
var_dump(posix_isatty($f));
var_dump(posix_ttyname($f));
fclose($f);
error_reporting(E_ALL);
var_dump(posix_isatty(null));
var_dump(posix_isatty(false), posix_isatty(true), posix_isatty(1));
var_dump(posix_isatty(1.0));
var_dump(posix_isatty(5.5));
var_dump(posix_isatty("1"), posix_isatty("1.0"));
var_dump(posix_isatty("5.5"));
var_dump(posix_isatty("Hello"));
var_dump(posix_isatty([]));
var_dump(posix_isatty(new stdClass()));
var_dump(posix_isatty(-1));
var_dump(posix_isatty(10024));
var_dump(posix_isatty(2**50+1));
echo posix_strerror(posix_get_last_error()), "\n";
var_dump(posix_ttyname(null));
var_dump(posix_ttyname(1.0));
var_dump(posix_ttyname(5.5));
var_dump(posix_ttyname("1"));
var_dump(posix_ttyname("5.5"));
var_dump(posix_ttyname("Hello"));
var_dump(posix_ttyname([]));
var_dump(posix_ttyname(new stdClass()));
var_dump(posix_ttyname(-1));
var_dump(posix_ttyname(2**50+1));
echo posix_strerror(posix_get_last_error()), "\n";
// a user-space stream whose stream_cast refuses: the cast warning fires
class NoCast {
    public $context; public $handle;
    public function stream_cast(int $castAs) { return false; }
    public function stream_open($p, $m, $o, &$op) { return true; }
    public function stream_close() {}
}
stream_wrapper_register('nocast', NoCast::class);
$fp = fopen('nocast://x', 'r+');
var_dump(posix_isatty($fp));
var_dump(posix_ttyname($fp));
fclose($fp);
// a non-stream resource type
$ctx = stream_context_create();
var_dump(@posix_isatty($ctx));
var_dump(@posix_ttyname($ctx));
"#)
        .with_script()
        .check(r#"bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)

Deprecated: posix_isatty(): Passing null to parameter #1 ($file_descriptor) of type int is deprecated in @SCRIPT@ on line 11
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)

Deprecated: Implicit conversion from float 5.5 to int loses precision in @SCRIPT@ on line 14
bool(false)
bool(false)
bool(false)

Deprecated: Implicit conversion from float-string "5.5" to int loses precision in @SCRIPT@ on line 16
bool(false)

Warning: posix_isatty(): Argument #1 ($file_descriptor) must be of type int|resource, string given in @SCRIPT@ on line 17
bool(false)

Warning: posix_isatty(): Argument #1 ($file_descriptor) must be of type int|resource, array given in @SCRIPT@ on line 18
bool(false)

Warning: posix_isatty(): Argument #1 ($file_descriptor) must be of type int|resource, stdClass given in @SCRIPT@ on line 19
bool(false)

Warning: posix_isatty(): Argument #1 ($file_descriptor) must be between 0 and 2147483647 in @SCRIPT@ on line 20
bool(false)
bool(false)

Warning: posix_isatty(): Argument #1 ($file_descriptor) must be between 0 and 2147483647 in @SCRIPT@ on line 22
bool(false)
Bad file descriptor

Deprecated: posix_ttyname(): Passing null to parameter #1 ($file_descriptor) of type int is deprecated in @SCRIPT@ on line 24
bool(false)
bool(false)

Deprecated: Implicit conversion from float 5.5 to int loses precision in @SCRIPT@ on line 26
bool(false)
bool(false)

Deprecated: Implicit conversion from float-string "5.5" to int loses precision in @SCRIPT@ on line 28
bool(false)

Warning: posix_ttyname(): Argument #1 ($file_descriptor) must be of type int|resource, string given in @SCRIPT@ on line 29
bool(false)

Warning: posix_ttyname(): Argument #1 ($file_descriptor) must be of type int|resource, array given in @SCRIPT@ on line 30
bool(false)

Warning: posix_ttyname(): Argument #1 ($file_descriptor) must be of type int|resource, stdClass given in @SCRIPT@ on line 31

Warning: Object of class stdClass could not be converted to int in @SCRIPT@ on line 31
bool(false)

Warning: posix_ttyname(): Argument #1 ($file_descriptor) must be between 0 and 2147483647 in @SCRIPT@ on line 32
bool(false)

Warning: posix_ttyname(): Argument #1 ($file_descriptor) must be between 0 and 2147483647 in @SCRIPT@ on line 33
bool(false)
Bad file descriptor

Warning: posix_isatty(): Could not use stream of type 'user-space' in @SCRIPT@ on line 44
bool(false)

Warning: posix_ttyname(): Could not use stream of type 'user-space' in @SCRIPT@ on line 45
bool(false)

Fatal error: Uncaught TypeError: posix_isatty(): supplied resource is not a valid stream resource in @SCRIPT@:49
Stack trace:
#0 @SCRIPT@(49): posix_isatty(Resource id #8)
#1 {main}
  thrown in @SCRIPT@ on line 49
"#.as_bytes(), 255);
}

#[test]
fn user_group() {
    super::Case::new(
        "posix/user_group.php",
        r#"<?php
// requires: posix
// Compare identities and database fields without pinning the builder’s account.
$gid = posix_getgid();
$grp = posix_getgrgid($gid);
var_dump(is_array($grp));
var_dump($grp['gid'] === $gid);
$systemGroup = posix_getgrgid(0);
var_dump(array_keys($systemGroup), $systemGroup['gid'] === 0, is_array($systemGroup['members']),
    posix_getgrnam($systemGroup['name']) === $systemGroup);
var_dump(posix_getgrnam($grp['name'])['gid'] === $gid);
var_dump(posix_getgrnam(''));
var_dump(posix_getgrnam('no_such_group_zzz'));
$uid = posix_geteuid();
$pw = posix_getpwuid($uid);
var_dump(is_array($pw));
var_dump($pw['uid'] === $uid, posix_getgrgid($pw['gid'])['gid'] === $pw['gid']);
var_dump($pw['name'] === posix_getpwnam($pw['name'])['name']);
var_dump(posix_getpwnam(''));
var_dump(posix_getpwnam('no_such_user_zzz'));
$root = posix_getpwuid(0);
var_dump(array_keys($root), $root['uid'] === 0, $root['name'] === 'root',
    posix_getpwnam('root') === $root, is_string($root['dir']), is_string($root['shell']));
$groups = posix_getgroups();
var_dump(is_array($groups));
var_dump(posix_initgroups('', 0));
var_dump(posix_getlogin() === false || is_string(posix_getlogin()));
"#,
    )
    .check(
        r#"bool(true)
bool(true)
array(4) {
  [0]=>
  string(4) "name"
  [1]=>
  string(6) "passwd"
  [2]=>
  string(7) "members"
  [3]=>
  string(3) "gid"
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
array(7) {
  [0]=>
  string(4) "name"
  [1]=>
  string(6) "passwd"
  [2]=>
  string(3) "uid"
  [3]=>
  string(3) "gid"
  [4]=>
  string(5) "gecos"
  [5]=>
  string(3) "dir"
  [6]=>
  string(5) "shell"
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}
