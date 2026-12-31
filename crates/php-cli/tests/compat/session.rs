#[test]
fn destroy() {
    super::Case::new(
        "session/destroy.php",
        r#"<?php
// session_destroy() removes the store and leaves $_SESSION intact
$dir = sys_get_temp_dir() . '/php-rs-session-destroy-' . getmypid();
@mkdir($dir);
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
session_id('destroycase');
session_start();
$_SESSION['keep'] = 'me';
var_dump(session_destroy());
// the destroyed file is gone from the directory listing
var_dump(scandir($dir));
var_dump($_SESSION);
var_dump(session_status());
@rmdir($dir);
"#,
    )
    .check(
        r#"bool(true)
array(2) {
  [0]=>
  string(1) "."
  [1]=>
  string(2) ".."
}
array(1) {
  ["keep"]=>
  string(2) "me"
}
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn encode_decode() {
    super::Case::new("session/encode_decode.php", r#"<?php
// session_encode()/session_decode() round-trip for the three serializers
$dir = sys_get_temp_dir() . '/php-rs-session-enc-' . getmypid();
@mkdir($dir);
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
foreach (['php', 'php_binary', 'php_serialize'] as $ser) {
    ini_set('session.serialize_handler', $ser);
    session_id('enc' . substr(md5($ser), 0, 8));
    session_start();
    $_SESSION = ['a' => 1, 'b' => 'two', 'c' => [3, 4], 'd' => true, 'e' => 1.5, 'f' => null];
    $data = session_encode();
    echo $ser, ': ', $data, "\n";
    $_SESSION = [];
    var_dump(session_decode($data));
    var_dump($_SESSION);
    session_destroy();
}
@rmdir($dir);
"#)
        .with_script()
        .check(r#"php: a|i:1;b|s:3:"two";c|a:2:{i:0;i:3;i:1;i:4;}d|b:1;e|d:1.5;f|N;
bool(true)
array(6) {
  ["a"]=>
  int(1)
  ["b"]=>
  string(3) "two"
  ["c"]=>
  array(2) {
    [0]=>
    int(3)
    [1]=>
    int(4)
  }
  ["d"]=>
  bool(true)
  ["e"]=>
  float(1.5)
  ["f"]=>
  NULL
}

Warning: ini_set(): Session ini settings cannot be changed after headers have already been sent (sent from @SCRIPT@ on line 13) in @SCRIPT@ on line 8

Warning: session_start(): Session cache limiter cannot be sent after headers have already been sent (sent from @SCRIPT@ on line 13) in @SCRIPT@ on line 10
php_binary: a|i:1;b|s:3:"two";c|a:2:{i:0;i:3;i:1;i:4;}d|b:1;e|d:1.5;f|N;

Warning: session_decode(): Session data cannot be decoded when there is no active session in @SCRIPT@ on line 15
bool(false)
array(0) {
}

Warning: session_destroy(): Trying to destroy uninitialized session in @SCRIPT@ on line 17

Warning: ini_set(): Session ini settings cannot be changed after headers have already been sent (sent from @SCRIPT@ on line 13) in @SCRIPT@ on line 8

Warning: session_start(): Session cache limiter cannot be sent after headers have already been sent (sent from @SCRIPT@ on line 13) in @SCRIPT@ on line 10
php_serialize: a|i:1;b|s:3:"two";c|a:2:{i:0;i:3;i:1;i:4;}d|b:1;e|d:1.5;f|N;

Warning: session_decode(): Session data cannot be decoded when there is no active session in @SCRIPT@ on line 15
bool(false)
array(0) {
}

Warning: session_destroy(): Trying to destroy uninitialized session in @SCRIPT@ on line 17
"#.as_bytes(), 0);
}

#[test]
fn files_repeated_write() {
    super::Case::new("session/files_repeated_write.php", r#"<?php
// requires: session

$dir = sys_get_temp_dir() . '/session-write-' . bin2hex(random_bytes(8));
mkdir($dir);
$id = 'repeated-write';
$file = "$dir/sess_$id";
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
ini_set('session.gc_probability', '0');

try {
    $handler = new SessionHandler();
    session_set_save_handler($handler);
    session_id($id);
    session_start();
    var_dump($handler->write($id, 'key|s:10:"long value";'));
    var_dump($handler->write($id, 'key|s:1:"x";'));
    session_abort();

    session_start(['read_and_close' => true]);
    var_dump($_SESSION, file_get_contents($file));
} finally {
    if (session_status() === PHP_SESSION_ACTIVE) {
        session_abort();
    }
    if (is_file($file)) {
        unlink($file);
    }
    rmdir($dir);
}
"#)
        .check(b"bool(true)\nbool(true)\narray(1) {\n  [\"key\"]=>\n  string(1) \"x\"\n}\nstring(12) \"key|s:1:\"x\";\"\n", 0);
}

#[test]
fn gh12504_autoload_fatal() {
    super::Case::new("session/gh12504_autoload_fatal.php", r#"<?php
// GH-12504: fatal in an autoloader during session_start() still yields
// "Warning: Unknown: Failed to decode session object..." (bailout clears the
// active frame, so the docref is Unknown — not session_start()), then the
// shutdown function sees an empty $_SESSION. Force traces off: that is the
// mode where a wrong current_function_name() prefix used to leak.
ini_set('fatal_error_backtraces', '0');

class TestSessionHandler implements SessionHandlerInterface
{
    public function close(): bool
    {
        return true;
    }
    public function destroy(string $id): bool
    {
        return true;
    }
    public function gc(int $max_lifetime): int|false
    {
        return 0;
    }
    public function open(string $path, string $name): bool
    {
        return true;
    }
    public function read(string $id): string|false
    {
        return 'before|i:1234;test|O:4:"Test":0:{}after|i:5678;';
    }
    public function write($id, $data): bool
    {
        echo 'Write session:' . PHP_EOL;
        echo $data . PHP_EOL;
        return true;
    }
}

register_shutdown_function(function () {
    echo "In shutdown function\n";
    var_dump($_SESSION);
});

session_set_save_handler(new TestSessionHandler());

spl_autoload_register(function () {
    eval('class Test {public int $var = null;}');
    return true;
});

session_start();
"#)
        .check(r#"
Fatal error: Default value for property of type int may not be null. Use the nullable type ?int to allow null default value in Standard input code(47) : eval()'d code on line 1

Warning: Unknown: Failed to decode session object. Session has been destroyed in Unknown on line 0
In shutdown function
array(0) {
}
"#.as_bytes(), 255);
}

#[test]
fn ini_deactivate() {
    super::Case::new("session/ini_deactivate.php", r#"<?php
// ini_deactivate re-runs a directive's handler at request shutdown with
// the value it had before the runtime change; the trans-sid handlers warn only
// when that value is not the built-in default, so no shutdown line may appear
ini_set('session.trans_sid_hosts', 'php.net');
ini_set('session.trans_sid_tags', 'a=href');
echo session_status() === PHP_SESSION_NONE ? "done\n" : "active\n";"#)
        .check(r#"
Deprecated: ini_set(): Usage of session.trans_sid_hosts INI setting is deprecated in Standard input code on line 5

Deprecated: ini_set(): Usage of session.trans_sid_tags INI setting is deprecated in Standard input code on line 6
done
"#.as_bytes(), 0);
}

#[test]
fn module_shutdown() {
    super::Case::new("session/module_shutdown.php", r#"<?php
// requires: session pcntl posix
// Session RSHUTDOWN runs after output-buffer teardown and pcntl cleanup.
// No random session id or filesystem is printed.
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
// SIGWINCH's default disposition ignores it, so the probe never terminates
// the test process when pcntl has already reset its handlers.
pcntl_signal(SIGWINCH, function () { echo "signal\n"; });
class ExtensionModuleSessionHandler implements SessionHandlerInterface {
    public function open(string $path, string $name): bool { echo "open\n"; return true; }
    public function close(): bool { echo "close\n"; return true; }
    public function read(string $id): string|false { echo "read\n"; return ''; }
    public function write(string $id, string $data): bool {
        echo "write:", $data, "\n";
        posix_kill(getmypid(), SIGWINCH);
        pcntl_signal_dispatch();
        return true;
    }
    public function destroy(string $id): bool { return true; }
    public function gc(int $lifetime): int|false { return 0; }
}
session_set_save_handler(new ExtensionModuleSessionHandler, false);
session_id('extension-lifecycle');
session_start();
$_SESSION['value'] = 42;
ob_start(function ($buffer) { return "buffer[" . $buffer . "]\n"; });
echo "body\n";
register_shutdown_function(function () {
    echo "user shutdown\n";
    $_SESSION['shutdown'] = true;
});
class ExtensionShutdownObject {
    public function __destruct() { echo "destructor\n"; }
}
$object = new ExtensionShutdownObject;
"#)
        .check(b"open\nread\nbuffer[body\nuser shutdown\ndestructor\n]\nwrite:value|i:42;shutdown|b:1;\nclose\n", 0);
}

#[test]
fn owned_snapshot_options() {
    super::Case::new("session/owned_snapshot_options.php", super::shared::SESSION_OWNED_SNAPSHOT_OPTIONS)
        .check(b"1:first|i:1;nested|a:1:{s:5:\"value\";i:2;}last|s:4:\"tail\";object|O:20:\"SnapshotSessionValue\":1:{s:5:\"value\";i:3;}:1:2\n", 0);
}

#[test]
fn roundtrip() {
    super::Case::new("session/roundtrip.php", r#"<?php
// start, write, close, then reopen the same id from the same save_path
$dir = sys_get_temp_dir() . '/php-rs-session-' . getmypid();
@mkdir($dir);
ini_set('session.save_path', $dir);
ini_set('session.use_cookies', '0');
session_start();
$id = session_id();
$_SESSION['n'] = 42;
$_SESSION['s'] = 'text';
$_SESSION['arr'] = [1, 2, 3];
echo session_encode(), "\n";
var_dump(session_write_close());
var_dump(session_status());

session_id($id);
session_start();
var_dump($_SESSION);
var_dump(session_destroy());
var_dump(session_status());
@unlink($dir . '/sess_' . $id);
@rmdir($dir);
"#)
        .check(r#"n|i:42;s|s:4:"text";arr|a:3:{i:0;i:1;i:1;i:2;i:2;i:3;}
bool(true)
int(1)

Warning: session_start(): Session cache limiter cannot be sent after headers have already been sent (sent from Standard input code on line 12) in Standard input code on line 17
array(0) {
}

Warning: session_destroy(): Trying to destroy uninitialized session in Standard input code on line 19
bool(false)
int(1)
"#.as_bytes(), 0);
}

#[test]
fn trans_sid() {
    super::Case::new("session/trans_sid.php", r#"<?php
// session.use_trans_sid with no session cookie: the id goes into URLs and
// forms through the session URL-Rewriter (session.c:1670)
error_reporting(0); // the ini_set deprecations would send the headers first
ini_set('session.use_trans_sid', '1');
ini_set('session.use_cookies', '0');
ini_set('session.use_only_cookies', '0');
session_id('transsid1234');
session_start();
?>
<a href="/link?a=b">t</a>
<a href="https://other.example/x">u</a>
<form action="x.php"><input name="i"></form>
"#)
        .check(r#"<a href="/link?a=b&PHPSESSID=transsid1234">t</a>
<a href="https://other.example/x">u</a>
<form action="x.php"><input type="hidden" name="PHPSESSID" value="transsid1234" /><input name="i"></form>
"#.as_bytes(), 0);
}
