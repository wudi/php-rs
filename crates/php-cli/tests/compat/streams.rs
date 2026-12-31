#[test]
fn append_position() {
    super::Case::new(
        "streams/append_position.php",
        r#"<?php
// plain_wrapper.c: O_APPEND writes land at EOF while stream->position (ftell)
// stays where it was, and fopen's "a+" keeps the fd out of append mode when
// Rust's OpenOptions would have seeked before every write.
$file = sys_get_temp_dir() . '/php_rs_append_' . getmypid() . '.txt';
file_put_contents($file, '0123456789');
$fp = fopen($file, 'a+');
var_dump(ftell($fp));
var_dump(fwrite($fp, 'AB'));
var_dump(ftell($fp));
var_dump(fread($fp, 100));
ftruncate($fp, 0);
var_dump(ftell($fp));
var_dump(fwrite($fp, 'XY'));
var_dump(ftell($fp));
rewind($fp);
var_dump(fread($fp, 100));
fclose($fp);
echo file_get_contents($file), "\n";
unlink($file);
"#,
    )
    .check(
        b"int(0)\nint(2)\nint(2)\nstring(0) \"\"\nint(2)\nint(2)\nint(4)\nstring(2) \"XY\"\nXY\n",
        0,
    );
}

#[test]
fn basic() {
    super::Case::new("streams/basic.php", r#"<?php
$p = __DIR__ . "/basic_tmp.txt";
$f = fopen($p, "w+");
var_dump(fwrite($f, "hello\nworld\0!"));
var_dump(ftell($f));
var_dump(rewind($f));
var_dump(fread($f, 6));
var_dump(fgets($f));
var_dump(feof($f));
var_dump(fgets($f));
var_dump(feof($f));
var_dump(fread($f, 4));
var_dump(fseek($f, 0));
var_dump(feof($f));
var_dump(fgetc($f), fgetc($f));
var_dump(fgets($f, 3));
var_dump(fwrite($f, "AB", 1));
rewind($f);
var_dump(fread($f, 100));
var_dump(fclose($f));
var_dump(get_resource_type($f), is_resource($f), get_debug_type($f));
try { fread($f, 5); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(fopen(__DIR__ . "/no_such_stream_file", "r"));
"#)
        .with_script()
        .fixture("streams/basic_tmp.txt", include_bytes!("../../../../tests/cases/streams/basic_tmp.txt"))
        .check(b"int(13)\nint(13)\nbool(true)\nstring(6) \"hello\n\"\nstring(7) \"world\0!\"\nbool(true)\nbool(false)\nbool(true)\nstring(0) \"\"\nint(0)\nbool(false)\nstring(1) \"h\"\nstring(1) \"e\"\nstring(2) \"ll\"\nint(1)\nstring(13) \"hellA\nworld\0!\"\nbool(true)\nstring(7) \"Unknown\"\nbool(false)\nstring(17) \"resource (closed)\"\nfread(): Argument #1 ($stream) must be an open stream resource\n\nWarning: fopen(@ROOT@/tests/cases/streams/no_such_stream_file): Failed to open stream: No such file or directory in @SCRIPT@ on line 23\nbool(false)\n", 0);
}

#[test]
fn cast_buffered_warning() {
    super::Case::new("streams/cast_buffered_warning.php", r#"<?php
// cast.c:333: handing a buffered stream to proc_open warns about the bytes
// the child will never see.
$s = popen('printf "1\n2\n3\n"', 'r');
fgets($s);
$p = proc_open('cat', [0 => $s, 1 => ['pipe', 'w']], $pipes);
var_dump(stream_get_contents($pipes[1]));
"#)
        .check(r#"
Warning: proc_open(): 4 bytes of buffered data lost during stream conversion! in Standard input code on line 6
string(0) ""
"#.as_bytes(), 0);
}

#[test]
fn chunk_size() {
    super::Case::new(
        "streams/chunk_size.php",
        r#"<?php
// stream_set_chunk_size / stream_supports_lock / stream_isatty / fputs
// (streamsfuncs.c:1424, 1589, 1601; basic_functions_arginfo.h fputs alias)
$f = fopen('php://memory', 'r+');
var_dump(stream_set_chunk_size($f, 100));
var_dump(stream_set_chunk_size($f, 8192));
try {
    stream_set_chunk_size($f, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    stream_set_chunk_size($f, -1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
// memory/temp ops answer NOTIMPL for LOCKING; the plain-files ops answer OK
var_dump(stream_supports_lock($f));
$t = tmpfile();
var_dump(stream_supports_lock($t));
var_dump(stream_isatty($f));
var_dump(stream_isatty(STDOUT));
// fputs is the fwrite fentry
$m = fopen('php://memory', 'r+');
var_dump(fputs($m, 'xy'));
var_dump(fputs($m, 'z', 1));
rewind($m);
var_dump(fread($m, 10));
fclose($m);
fclose($f);
fclose($t);
"#,
    )
    .check(
        r#"int(8192)
int(100)
stream_set_chunk_size(): Argument #2 ($size) must be greater than 0
stream_set_chunk_size(): Argument #2 ($size) must be greater than 0
bool(false)
bool(true)
bool(false)
bool(false)
int(2)
int(1)
string(3) "xyz"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn copy_wrappers() {
    super::Case::new("streams/copy_wrappers.php", r#"<?php
// copy() is stream to stream (file.c:1407 php_copy_file_ctx), so a data://
// source works; the same file is not copied onto itself, and an unknown
// wrapper warns from the locate call before the stat.
$fn = tempnam(sys_get_temp_dir(), 'cp');
$data = 'data://plain/text;base64,' . base64_encode('hello');
var_dump(copy($data, $fn));
var_dump(file_get_contents($fn));

var_dump(copy($fn, $fn));
var_dump(copy($fn, sys_get_temp_dir()));
var_dump(copy('nope://x', $fn));
var_dump(file_get_contents($fn));
unlink($fn);
"#)
        .check(r#"bool(true)
string(5) "hello"
bool(false)

Warning: copy(): The second argument to copy() function cannot be a directory in Standard input code on line 11
bool(false)

Warning: copy(): Unable to find the wrapper "nope" - did you forget to enable it when you configured PHP? in Standard input code on line 12

Warning: copy(): Unable to find the wrapper "nope" - did you forget to enable it when you configured PHP? in Standard input code on line 12

Warning: copy(): Unable to find the wrapper "nope" - did you forget to enable it when you configured PHP? in Standard input code on line 12

Warning: copy(nope://x): Failed to open stream: No such file or directory in Standard input code on line 12
bool(false)
string(5) "hello"
"#.as_bytes(), 0);
}

#[test]
fn data_readonly() {
    super::Case::new("streams/data_readonly.php", r#"<?php
// data:// is read-only whatever the mode (memory.c:743), and
// file_put_contents reports it with its own warning shapes (file.c:495).
var_dump(file_put_contents('data://text/plain,cccc', 'data'));
var_dump(file_put_contents('data://text/plain,cccc', ['ab', 'cd']));
var_dump(file_put_contents('data://text/plain,cccc', ''));
$f = fopen('data://text/plain,cccc', 'r+');
var_dump(fwrite($f, 'x'));
var_dump(fread($f, 10));
"#)
        .check(r#"
Notice: file_put_contents(): Stream is not writable in Standard input code on line 4
bool(false)

Notice: file_put_contents(): Stream is not writable in Standard input code on line 5

Warning: file_put_contents(): Failed to write 2 bytes to data://text/plain,cccc in Standard input code on line 5
bool(false)
int(0)

Notice: fwrite(): Stream is not writable in Standard input code on line 8
bool(false)
string(4) "cccc"
"#.as_bytes(), 0);
}

#[test]
fn file_uri_open_basedir() {
    super::Case::new("streams/file_uri_open_basedir.php", r#"<?php
ini_set('open_basedir', __DIR__);

var_dump(file_get_contents('file://' . __FILE__) === file_get_contents(__FILE__));
var_dump(file_get_contents('file://' . dirname(__DIR__) . '/strings/builtins.php'));
var_dump(file_get_contents('file://' . __DIR__ . '/missing-file-uri-fixture'));
"#)
        .with_script()
        .fixture("strings/builtins.php", super::STRINGS_BUILTINS_PHP.as_bytes())
        .check(r#"bool(true)

Warning: file_get_contents(): open_basedir restriction in effect. File(@ROOT@/tests/cases/strings/builtins.php) is not within the allowed path(s): (@ROOT@/tests/cases/streams) in @SCRIPT@ on line 5

Warning: file_get_contents(file://@ROOT@/tests/cases/strings/builtins.php): Failed to open stream: Operation not permitted in @SCRIPT@ on line 5
bool(false)

Warning: file_get_contents(file://@ROOT@/tests/cases/streams/missing-file-uri-fixture): Failed to open stream: No such file or directory in @SCRIPT@ on line 6
bool(false)
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-bz2", feature = "ext-zlib"))]
#[test]
fn filters() {
    super::Case::new("streams/filters.php", r#"<?php
// Built-in stream filters: string.*, convert.base64-*, convert.quoted-printable-*
// (ext/standard/filters.c) and the stream_filter_* API (streamsfuncs.c:1205).
var_dump(stream_get_filters());

$fp = tmpfile();
fwrite($fp, "this is a lowercase string.\n");
fseek($fp, 5);
stream_filter_append($fp, "string.toupper");
while (!feof($fp)) {
    echo fread($fp, 5);
}
fclose($fp);

// append on a read chain winds the already-buffered bytes through the filter
$m = fopen('php://memory', 'r+b');
fwrite($m, '123');
rewind($m);
$f = stream_filter_append($m, 'string.rot13', STREAM_FILTER_READ);
var_dump(get_resource_type($f));
$out = '';
while (!feof($m)) {
    $out .= stream_get_line($m, 1024);
}
var_dump($out);
fclose($m);

// quoted-printable-encode with the line-length / line-break-chars parameters
foreach ([74, 6] as $len) {
    $fd = fopen('php://temp', 'w+');
    fwrite($fd, "FIRST  \nSECOND");
    rewind($fd);
    stream_filter_append($fd, 'convert.quoted-printable-encode', STREAM_FILTER_READ, [
        'line-break-chars' => "\n",
        'line-length' => $len,
    ]);
    var_dump(stream_get_contents($fd, -1, 0));
    fclose($fd);
}

// base64 encode/decode round trip through a write chain
$t = fopen('php://temp', 'w+');
stream_filter_append($t, 'convert.base64-encode', STREAM_FILTER_WRITE);
fwrite($t, 'hello world!');
rewind($t);
var_dump(fread($t, 100));
fclose($t);
foreach (['aGVsbG8=', 'cm91bmQgdHJpcA=='] as $b64) {
    $d = fopen('php://temp', 'w+');
    stream_filter_append($d, 'convert.base64-decode', STREAM_FILTER_WRITE);
    fwrite($d, $b64);
    rewind($d);
    var_dump(fread($d, 100));
    fclose($d);
}

// an unknown name warns and returns false
$z = fopen('php://memory', 'r+');
var_dump(stream_filter_append($z, 'no.such.filter'));
fclose($z);
"#)
        .check(r#"array(9) {
  [0]=>
  string(6) "zlib.*"
  [1]=>
  string(7) "bzip2.*"
  [2]=>
  string(15) "convert.iconv.*"
  [3]=>
  string(12) "string.rot13"
  [4]=>
  string(14) "string.toupper"
  [5]=>
  string(14) "string.tolower"
  [6]=>
  string(9) "convert.*"
  [7]=>
  string(8) "consumed"
  [8]=>
  string(7) "dechunk"
}
IS A LOWERCASE STRING.
string(13) "stream filter"
string(3) "123"
string(18) "FIRST=20=20
SECOND"
string(24) "FIRST=
=20=
=20
SECON=
D"
string(16) "aGVsbG8gd29ybGQh"
string(5) "hello"
string(10) "round trip"

Warning: stream_filter_append(): Unable to locate filter "no.such.filter" in Standard input code on line 59
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn get_contents_length() {
    super::Case::new(
        "streams/get_contents_length.php",
        r#"<?php
// stream_get_contents($length < -1) is a ValueError (streamsfuncs.c:448);
// $length = null means COPY_ALL and must not be rejected.
$t = tmpfile();
fwrite($t, 'abcd');
var_dump(stream_get_contents($t, 2, 1));
try {
    stream_get_contents($t, -2);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
rewind($t);
var_dump(stream_get_contents($t, null, 0));
rewind($t);
var_dump(stream_get_contents($t, -1, 0));
fclose($t);
"#,
    )
    .check(
        r#"string(2) "bc"
stream_get_contents(): Argument #2 ($length) must be greater than or equal to -1
string(4) "abcd"
string(4) "abcd"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn get_resources() {
    super::Case::new("streams/get_resources.php", r#"<?php
// get_resources() (builtin_functions.c:1578): every live resource keyed
// by id, optionally filtered by type name; a closed resource is gone.
$a = fopen('php://memory', 'w+');
$ctx = stream_context_create([]);
$b = fopen('php://memory', 'w+');
$f = stream_filter_append($b, 'string.toupper');
$p = proc_open('true', [], $pipes);

foreach ([null, 'stream', 'stream-context', 'stream filter', 'process', 'persistent stream', 'Unknown'] as $t) {
    $res = $t === null ? get_resources() : get_resources($t);
    echo var_export($t, true), " => ", implode(',', array_keys($res)), "\n";
}
try {
    get_resources('nope');
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
fclose($a);
echo "after fclose: ", implode(',', array_keys(get_resources('stream'))), "\n";
"#)
        .check(b"NULL => 1,2,3,4,5,6,7,8,9\n'stream' => 1,2,3,5,7\n'stream-context' => 4,6\n'stream filter' => 8\n'process' => 9\n'persistent stream' => \n'Unknown' => \nValueError: get_resources(): Argument #1 ($type) must be a valid resource type\nafter fclose: 1,2,3,7\n", 0);
}

#[test]
fn glob_wrapper_open_basedir() {
    super::Case::new("streams/glob_wrapper_open_basedir.php", r#"<?php
// The glob wrapper opens with STREAM_DISABLE_OPEN_BASEDIR and filters the
// matches itself (glob_wrapper.c:265), so `opendir("glob://...")` is not
// refused outright and simply lists nothing when every match is restricted;
// a plain directory path is still refused by the files wrapper.
ini_set('open_basedir', '/does_not_exist');

var_dump(opendir(__DIR__));

$d = opendir('glob://' . __DIR__);
var_dump(is_resource($d));
var_dump(readdir($d));
"#)
        .with_script()
        .check(r#"
Warning: opendir(): open_basedir restriction in effect. File(@ROOT@/tests/cases/streams) is not within the allowed path(s): (/does_not_exist) in @SCRIPT@ on line 8

Warning: opendir(@ROOT@/tests/cases/streams): Failed to open directory: Operation not permitted in @SCRIPT@ on line 8
bool(false)
bool(true)
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn include_realpath_cache() {
    super::Case::new(
        "streams/include_realpath_cache.php",
        super::shared::STREAMS_INCLUDE_REALPATH_CACHE,
    )
    .check(
        r#"int(17)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
int(31)
int(32)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn include_stream_close() {
    super::Case::new(
        "streams/include_stream_close.php",
        r#"<?php
class W {
    public $context;
    private static $nested = false;
    function stream_open() { echo "open\n"; return true; }
    function stream_read() { return ''; }
    function stream_set_option() {}
    function stream_stat() {}
    function stream_eof() {
        if (!W::$nested) { W::$nested = true; include 'Wrap://'; }
        return true;
    }
    function stream_close() { echo "close\n"; }
}
stream_wrapper_register('Wrap', W::class);
include 'Wrap://';
echo "done\n";
"#,
    )
    .check(b"open\nopen\nclose\nclose\ndone\n", 0);
}

#[test]
fn meta_data() {
    super::Case::new("streams/meta_data.php", r#"<?php
// stream_get_meta_data: same keys, same order, same values as php.

function show($h, $tag) {
    echo "== $tag\n";
    foreach (stream_get_meta_data($h) as $k => $v) {
        if ($k === "uri") {
            // the temp path is random; show only whether it is echoed verbatim
            $v = (str_contains($v, "/") ? "<path>" : $v);
        }
        echo "$k=", var_export($v, true), "\n";
    }
}

// plain files: mode normalization and the uri
// the differential runner runs both binaries at once, so the scratch file
// must not be shared between them
$path = __DIR__ . "/meta_data_tmp_" . getmypid() . ".txt";
file_put_contents($path, str_repeat("abcdefghij", 2000));
foreach (["r", "w", "a", "r+", "w+", "a+", "rb", "r+b", "rt"] as $m) {
    $h = fopen($path, $m);
    show($h, "plainfile $m");
    fclose($h);
}
// "x" only works on a path that does not exist yet
unlink($path);
$h = fopen($path, "x");
show($h, "plainfile x");
fclose($h);
$h = fopen("file://" . $path, "r");
show($h, "file:// r");
fclose($h);
file_put_contents($path, str_repeat("abcdefghij", 2000));

// unread_bytes after a partial read, and eof after reading to the end
$h = fopen($path, "r");
show($h, "plainfile fresh");
fread($h, 10);
show($h, "plainfile after fread 10");
fread($h, 8192);
show($h, "plainfile after fread 8192");
fseek($h, 0);
show($h, "plainfile after rewind");
fread($h, 100000);
show($h, "plainfile after read all");
fclose($h);
unlink($path);

// php://memory and php://temp
foreach (["r", "w", "a", "r+", "w+", "a+"] as $m) {
    $h = fopen("php://memory", $m);
    show($h, "memory $m");
    fclose($h);
}
$h = fopen("php://memory", "r+");
fwrite($h, "hello world");
rewind($h);
fread($h, 3);
show($h, "memory r+ after fread 3");
fread($h, 100);
show($h, "memory r+ after eof");
fclose($h);

foreach (["r", "w+", "a+"] as $m) {
    $h = fopen("php://temp", $m);
    show($h, "temp $m");
    fclose($h);
}
$h = fopen("php://temp/maxmemory:5", "w+");
fwrite($h, "0123456789");
show($h, "temp spilled");
fclose($h);

// stdio constants
show(STDIN, "STDIN");
show(STDERR, "STDERR");

// popen handles carry neither wrapper nor uri; the child must not read stdin
// (it would eat the differential runner's test list)
$p = popen("printf abc", "r");
show($p, "popen r");
// Drain after observing metadata so closing the pipe cannot race the child
// write and append an unrelated shell I/O error to the compared output.
stream_get_contents($p);
fclose($p);
$p = popen("cat > /dev/null", "w");
show($p, "popen w");
fclose($p);

// data:// carries the parsed wrapper_data
foreach (["data://text/plain,hello", "data://text/plain;base64,aGVsbG8=", "data://text/plain;charset=utf-8;base64,aGVsbG8=", "data:,x"] as $u) {
    $h = fopen($u, "r");
    show($h, $u);
    fclose($h);
}
"#)
        .with_script()
        .check(r#"== plainfile r
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile w
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='w'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile a
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='a'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile r+
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r+'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile w+
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='w+'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile a+
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='a+'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile rb
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='rb'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile r+b
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r+b'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile rt
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='rt'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile x
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='x'
unread_bytes=0
seekable=true
uri='<path>'
== file:// r
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile fresh
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile after fread 10
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=8182
seekable=true
uri='<path>'
== plainfile after fread 8192
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=8182
seekable=true
uri='<path>'
== plainfile after rewind
timed_out=false
blocked=true
eof=false
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== plainfile after read all
timed_out=false
blocked=true
eof=true
wrapper_type='plainfile'
stream_type='STDIO'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== memory r
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='rb'
unread_bytes=0
seekable=true
uri='<path>'
== memory w
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== memory a
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='a+b'
unread_bytes=0
seekable=true
uri='<path>'
== memory r+
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== memory w+
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== memory a+
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='a+b'
unread_bytes=0
seekable=true
uri='<path>'
== memory r+ after fread 3
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='MEMORY'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== memory r+ after eof
timed_out=false
blocked=true
eof=true
wrapper_type='PHP'
stream_type='MEMORY'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== temp r
wrapper_type='PHP'
stream_type='TEMP'
mode='rb'
unread_bytes=0
seekable=true
uri='<path>'
== temp w+
wrapper_type='PHP'
stream_type='TEMP'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== temp a+
wrapper_type='PHP'
stream_type='TEMP'
mode='a+b'
unread_bytes=0
seekable=true
uri='<path>'
== temp spilled
wrapper_type='PHP'
stream_type='TEMP'
mode='w+b'
unread_bytes=0
seekable=true
uri='<path>'
== STDIN
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='STDIO'
mode='rb'
unread_bytes=0
seekable=false
uri='<path>'
== STDERR
timed_out=false
blocked=true
eof=false
wrapper_type='PHP'
stream_type='STDIO'
mode='wb'
unread_bytes=0
seekable=false
uri='<path>'
== popen r
timed_out=false
blocked=true
eof=false
stream_type='STDIO'
mode='r'
unread_bytes=0
seekable=false
== popen w
timed_out=false
blocked=true
eof=false
stream_type='STDIO'
mode='w'
unread_bytes=0
seekable=false
== data://text/plain,hello
mediatype='text/plain'
base64=false
wrapper_type='RFC2397'
stream_type='RFC2397'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== data://text/plain;base64,aGVsbG8=
mediatype='text/plain'
base64=true
wrapper_type='RFC2397'
stream_type='RFC2397'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== data://text/plain;charset=utf-8;base64,aGVsbG8=
mediatype='text/plain'
charset='utf-8'
base64=true
wrapper_type='RFC2397'
stream_type='RFC2397'
mode='r'
unread_bytes=0
seekable=true
uri='<path>'
== data:,x
base64=false
wrapper_type='RFC2397'
stream_type='RFC2397'
mode='r'
unread_bytes=0
seekable=true
uri='data:,x'
"#.as_bytes(), 0);
}

#[test]
fn non_finite_timeout() {
    super::Case::new(
        "streams/non_finite_timeout.php",
        r#"<?php
// streamsfuncs.c: a non-finite timeout is a ValueError in both socket entry
// points, checked before the stream is even looked at.
$socket = stream_socket_server('tcp://127.0.0.1:0', $errno, $errstr);
foreach ([NAN, -NAN, INF, -INF] as $value) {
    try {
        stream_socket_accept($socket, $value);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
fclose($socket);
foreach ([NAN, -NAN, INF, -INF] as $value) {
    try {
        stream_socket_client('tcp://127.0.0.1:1', timeout: $value);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
    )
    .check(
        r#"stream_socket_accept(): Argument #2 ($timeout) must be a finite value
stream_socket_accept(): Argument #2 ($timeout) must be a finite value
stream_socket_accept(): Argument #2 ($timeout) must be a finite value
stream_socket_accept(): Argument #2 ($timeout) must be a finite value
stream_socket_client(): Argument #4 ($timeout) must be a finite value
stream_socket_client(): Argument #4 ($timeout) must be a finite value
stream_socket_client(): Argument #4 ($timeout) must be a finite value
stream_socket_client(): Argument #4 ($timeout) must be a finite value
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nonblock_pipe_read() {
    super::Case::new(
        "streams/nonblock_pipe_read.php",
        r#"<?php
// plain_wrapper.c:463: a read on a non-blocking pipe with no data is a
// transient error (EAGAIN), which the op reports as 0 bytes, not a notice.
// Keep the child alive until stdin is closed below. An immediately exiting
// child races EAGAIN against EOF, including on the reference interpreter.
$p = proc_open('cat', [0 => ['pipe', 'r'], 1 => ['pipe', 'w']], $pipes);
stream_set_blocking($pipes[1], false);
var_dump(stream_get_contents($pipes[1]));
var_dump(stream_get_meta_data($pipes[1])['eof']);
stream_set_blocking($pipes[1], true);
fclose($pipes[1]);
fclose($pipes[0]);
proc_close($p);
"#,
    )
    .with_script()
    .check(b"string(0) \"\"\nbool(false)\n", 0);
}

#[test]
fn nonblock_write() {
    super::Case::new(
        "streams/nonblock_write.php",
        r#"<?php
// xp_socket.c:101: EWOULDBLOCK on a non-blocking stream is a 0-byte write, so
// fwrite() reports int(0) rather than failing.
[$a, $b] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
stream_set_blocking($a, false);
$str = str_repeat('a', 1000000);
var_dump(fwrite($a, $str));
var_dump(fwrite($a, $str));
var_dump(fwrite($a, 'x'));
"#,
    )
    .check(b"int(8192)\nint(0)\nint(0)\n", 0);
}

#[test]
fn persistent_ids() {
    super::Case::new(
        "streams/persistent_ids.php",
        r#"<?php
// fsockopen passes no context, so no default-context resource is allocated and
// resource ids start at 4 (fsock.c:111).
$code = null;
$err = null;
$a = pfsockopen('udp://127.0.0.1', '63844', $code, $err, -1);
var_dump(get_resource_id($a));
$b = pfsockopen('udp://127.0.0.1', '63844', $code, $err, -1);
var_dump($a === $b, get_resource_id($b));
var_dump(get_resource_id(STDIN), get_resource_id(STDOUT));
"#,
    )
    .with_script()
    .check(b"int(4)\nbool(true)\nint(4)\nint(1)\nint(2)\n", 0);
}

#[test]
fn php_fd() {
    super::Case::new("streams/php_fd.php", r#"<?php
// php://fd ignores the fopen mode entirely (php_fopen_wrapper.c:375-394):
// the stdio ops are always there, so a read mode still writes
$f = fopen("php://fd/1", "rkkk");
fwrite($f, "hi!\n");
fclose($f);
// the fd syntax errors are wrapper log entries: one caption per call
fopen("php://fd", "w");
fopen("php://fd/", "w");
fopen("php://fd/1/", "w");
echo "Done\n";
"#)
        .check(r#"hi!

Warning: fopen(): Invalid php:// URL specified in Standard input code on line 8

Warning: fopen(php://fd): Failed to open stream: operation failed in Standard input code on line 8

Warning: fopen(php://fd/): Failed to open stream: php://fd/ stream must be specified in the form php://fd/<orig fd> in Standard input code on line 9

Warning: fopen(php://fd/1/): Failed to open stream: php://fd/ stream must be specified in the form php://fd/<orig fd> in Standard input code on line 10
Done
"#.as_bytes(), 0);
}

#[test]
fn proc_blocked_meta() {
    super::Case::new(
        "streams/proc_blocked_meta.php",
        r#"<?php
// bug72853: stream_set_blocking flips O_NONBLOCK on the descriptor and
// stream_get_meta_data reads the flag back (plain_wrapper.c:730, 1034).
$descs = [0 => ['pipe', 'r'], 1 => ['pipe', 'w']];
$p = proc_open('true', $descs, $pipes, '.', null, null);
stream_set_blocking($pipes[1], false);
var_dump(stream_get_meta_data($pipes[1])['blocked']);
stream_set_blocking($pipes[1], true);
var_dump(stream_get_meta_data($pipes[1])['blocked']);
fclose($pipes[1]);
fclose($pipes[0]);
proc_close($p);
"#,
    )
    .check(b"bool(false)\nbool(true)\n", 0);
}

#[test]
fn proc_open_env() {
    super::Case::new("streams/proc_open_env.php", r#"<?php
// proc_open()'s environment values go through zval_get_string
// (proc_open.c:189): an array value warns and becomes "Array".
$env = ['test' => [1, 2, 3], 'PATH' => getenv('PATH')];
$p = proc_open('true', [1 => ['pipe', 'w']], $pipes, '.', $env);
var_dump(is_resource($p));
if (is_resource($p)) {
    stream_get_contents($pipes[1]);
    var_dump(proc_close($p));
}
var_dump(is_array($env['test']));
"#)
        .check(b"\nWarning: Array to string conversion in Standard input code on line 5\nbool(true)\nint(0)\nbool(true)\n", 0);
}

#[test]
fn read_failure() {
    super::Case::new(
        "streams/read_failure.php",
        r#"<?php
// A read on a stream opened for writing only fails inside the read op, which
// logs the 8192-byte chunk it asked for and returns -1.
$path = __DIR__ . "/read_fail_tmp.txt";
$h = fopen($path, "w");
var_dump(fread($h, 10));
var_dump(fgets($h));
var_dump(fgetc($h));
var_dump(fgets($h, 3));
var_dump(fread($h, 100000));
var_dump(feof($h));
fclose($h);
unlink($path);

// php://output has no read at all: eof is set and nothing is logged.
$o = fopen("php://output", "w");
var_dump(fread($o, 10));
var_dump(feof($o));
var_dump(fgetc($o));
fclose($o);

// php://memory opened "r" is a silent failure (PHP_STREAM_FLAG_SUPPRESS_ERRORS)
$m = fopen("php://memory", "r");
var_dump(fread($m, 10));
var_dump(feof($m));
fclose($m);
"#,
    )
    .with_script()
    .check(
        r#"
Notice: fread(): Read of 8192 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 6
bool(false)

Notice: fgets(): Read of 8192 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 7
bool(false)

Notice: fgetc(): Read of 8192 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 8
bool(false)

Notice: fgets(): Read of 8192 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 9
bool(false)

Notice: fread(): Read of 8192 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 10
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
string(0) ""
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn realpath_cache() {
    super::Case::new(
        "streams/realpath_cache.php",
        r#"<?php
// realpath_cache_get()/realpath_cache_size() and clearstatcache()'s
// $clear_realpath_cache argument (virtual_cwd.c:389, filestat.c:697).
// The entries' keys are the requested paths; their "realpath"/"expires"
// values vary, so only the shape is shown.
function shape(array $c): array {
    $out = [];
    foreach ($c as $k => $v) {
        $out[] = [substr($k, -12), $v['is_dir'], strlen($v['realpath']) > 0];
    }
    sort($out);
    return $out;
}

// the main script and every directory above it are seeded at startup
$expected = [__FILE__ => ['is_dir'=>false, 'realpath'=>__FILE__]];
for ($path = __DIR__; dirname($path) !== $path; $path = dirname($path)) {
    $expected[$path] = ['is_dir'=>true, 'realpath'=>$path];
}
var_dump(shape(realpath_cache_get()) === shape($expected));
var_dump(realpath_cache_size() > 0);

// realpath() adds the requested spelling, and keeps the resolved answer
$d = sys_get_temp_dir();
var_dump(realpath($d . '/../' . basename($d)) === realpath($d));
$before = array_keys(realpath_cache_get());

// clearstatcache() without the flag leaves the realpath buckets alone
clearstatcache();
var_dump(array_keys(realpath_cache_get()) === $before);

// clearstatcache(true, $path) drops only that path
clearstatcache(true, $d . '/../' . basename($d));
var_dump(in_array($d . '/../' . basename($d), array_keys(realpath_cache_get())));

// clearstatcache(true) drops everything
clearstatcache(true);
var_dump(realpath_cache_get());
"#,
    )
    .with_script()
    .check(
        b"bool(true)\nbool(true)\nbool(true)\nbool(true)\nbool(false)\narray(0) {\n}\n",
        0,
    );
}

#[test]
fn realpath_cached_parent() {
    super::Case::new(
        "streams/realpath_cached_parent.php",
        r#"<?php
$root = sys_get_temp_dir() . '/' . uniqid('realpath-parent-');
mkdir($root);
$root = realpath($root);
$parent = "$root/parent";
$leaf = "$parent/file";

try {
    mkdir($parent);
    mkdir("$root/replacement");
    touch($leaf);
    touch("$root/replacement/file");
    clearstatcache(true);
    var_dump(realpath($parent) === $parent);
    var_dump(realpath($leaf) === $leaf);
    clearstatcache(true, $leaf);

    // Change the directory from another process so these buckets stay cached.
    $command = '/bin/mv ' . escapeshellarg($parent) . ' ' . escapeshellarg("$root/original")
        . ' && /bin/ln -s replacement ' . escapeshellarg($parent);
    exec($command, $output, $status);
    if ($status !== 0) {
        throw new RuntimeException('Could not replace the test directory');
    }

    var_dump(realpath($leaf) === $leaf);
    clearstatcache(true, $parent);
    clearstatcache(true, $leaf);
    var_dump(realpath($leaf) === "$root/replacement/file");
} finally {
    @unlink($parent);
    @unlink("$root/original/file");
    @unlink("$root/replacement/file");
    @unlink($leaf);
    @rmdir($parent);
    @rmdir("$root/original");
    @rmdir("$root/replacement");
    @rmdir($root);
}
"#,
    )
    .check(b"bool(true)\nbool(true)\nbool(true)\nbool(true)\n", 0);
}

#[test]
fn select() {
    super::Case::new("streams/select.php", r#"<?php
// stream_select: by-ref array rewrite, key preservation, timeouts and the
// error order of streamsfuncs.c:730.

// a plain file is always ready
$r = [fopen(__FILE__, "r")];
$w = $e = null;
var_dump(stream_select($r, $w, $e, 0), count($r), $w, $e);
fclose($r[0]);

// keys survive the rewrite
$f = fopen(__FILE__, "r");
$r = [1 => $f, "myindex" => $f];
$w = $e = null;
stream_select($r, $w, $e, 0);
var_dump(array_keys($r));

// buffered data short-circuits the syscall and empties the other sets
fread($f, 1);
$w = [$f];
$e = [$f];
var_dump(stream_select($r, $w, $e, 0), count($r), count($w), count($e));
fclose($f);

// a timeout with no data returns 0
$r = [fopen(__FILE__, "r")];
$w = $e = null;
$pair = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$r = [$pair[0]];
var_dump(stream_select($r, $w, $e, 0, 1000));
fclose($pair[0]);
fclose($pair[1]);

// php://temp is selectable through its tmpfile cast, php://memory is not
$t = fopen("php://temp", "r+");
fwrite($t, "hi");
fseek($t, 0);
$r = [$t];
var_dump(stream_select($r, $w, $e, 0));

// errors: a non-resource entry is a TypeError, no selectable stream a
// ValueError, and the timeouts are validated last
foreach ([[1], [fopen("php://memory", "r+")]] as $bad) {
    $r = $bad;
    try {
        stream_select($r, $w, $e, 0);
    } catch (Throwable $t) {
        echo get_class($t), ": ", $t->getMessage(), "\n";
    }
}
$r = [fopen(__FILE__, "r")];
foreach ([[-1, 0], [0, -1], [null, 1]] as [$s, $u]) {
    try {
        stream_select($r, $w, $e, $s, $u);
    } catch (Throwable $t) {
        echo get_class($t), ": ", $t->getMessage(), "\n";
    }
}
"#)
        .with_script()
        .check(r#"int(1)
int(1)
NULL
NULL
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(7) "myindex"
}
int(2)
int(2)
int(0)
int(0)
int(0)
int(1)
ValueError: No stream arrays were passed

Warning: stream_select(): Cannot represent a stream of type MEMORY as a select()able descriptor in @SCRIPT@ on line 46
ValueError: No stream arrays were passed
ValueError: stream_select(): Argument #4 ($seconds) must be greater than or equal to 0
ValueError: stream_select(): Argument #5 ($microseconds) must be greater than or equal to 0
ValueError: stream_select(): Argument #5 ($microseconds) must be null when argument #4 ($seconds) is null
"#.as_bytes(), 0);
}

#[test]
fn set_buffer() {
    super::Case::new("streams/set_buffer.php", r#"<?php
// stream_set_read_buffer/stream_set_write_buffer: READ_BUFFER is streams.c's
// fallback for every op, so it always succeeds; WRITE_BUFFER needs a stdio
// FILE* (plain_wrapper.c:748), which a memory stream and a fd-based file lack.
$t = fopen('php://temp', 'w+');
var_dump(stream_set_write_buffer($t, 100));
var_dump(stream_set_read_buffer($t, 100));
var_dump(stream_set_read_buffer($t, 0));

$p = popen('true', 'r');
var_dump(stream_set_write_buffer($p, 100), stream_set_read_buffer($p, 100));
pclose($p);

$pr = proc_open('true', [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
var_dump(stream_set_write_buffer($pipes[1], 100), stream_set_read_buffer($pipes[2], 100));

class W
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    public function stream_set_option($option, $arg1, $arg2): bool
    {
        echo "option $option $arg1 $arg2\n";
        return $option === 2;
    }
}

stream_wrapper_register('buf', 'W');
$w = fopen('buf://x', 'r');
var_dump(stream_set_write_buffer($w, 64));
var_dump(stream_set_read_buffer($w, 0));
"#)
        .check(b"int(-1)\nint(0)\nint(0)\nint(0)\nint(0)\nint(-1)\nint(0)\noption 3 2 64\nint(-1)\noption 2 0 1024\nint(0)\n", 0);
}

#[test]
fn socket_default_timeout() {
    super::Case::new(
        "streams/socket_default_timeout.php",
        r#"<?php
ini_set('default_socket_timeout', '0');
$server = stream_socket_server('tcp://127.0.0.1:0');
var_dump(stream_socket_accept($server));
var_dump(stream_socket_accept($server, null));
"#,
    )
    .check(
        r#"
Warning: stream_socket_accept(): Accept failed: Operation timed out in Standard input code on line 4
bool(false)

Warning: stream_socket_accept(): Accept failed: Operation timed out in Standard input code on line 5
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn socket_set_blocking_alias() {
    super::Case::new(
        "streams/socket_set_blocking_alias.php",
        r#"<?php
// Both registered names control the stream's blocking mode.
$server = stream_socket_server('tcp://127.0.0.1:0');
$name = stream_socket_get_name($server, false);
$client = stream_socket_client("tcp://$name");
$peer = stream_socket_accept($server);
var_dump(stream_get_meta_data($client)['blocked']);
var_dump(socket_set_blocking($client, false));
var_dump(stream_get_meta_data($client)['blocked']);
var_dump(socket_set_blocking($client, true));
var_dump(stream_get_meta_data($client)['blocked']);
fclose($client);
fclose($peer);
fclose($server);
"#,
    )
    .check(
        b"bool(true)\nbool(true)\nbool(false)\nbool(true)\nbool(true)\n",
        0,
    );
}

#[test]
fn stat_cache_slots() {
    super::Case::new(
        "streams/stat_cache_slots.php",
        r#"<?php
$dir = sys_get_temp_dir() . '/php-rs-stat-slots-' . getmypid();
mkdir($dir);
$a = $dir . '/a';
$b = $dir . '/b';
file_put_contents($a, 'a');
file_put_contents($b, 'b');

function writeInChild($path, $contents) {
    $command = [PHP_BINARY, '-n', '-r', 'file_put_contents($argv[1], $argv[2]);', $path, $contents];
    $child = proc_open($command, [], $pipes);
    $status = proc_close($child);
    if ($status !== 0) {
        exit($status);
    }
}

var_dump(filemtime($a) > 0, filesize($a));
writeInChild($a, 'aa');
var_dump(filesize($a), filesize($b), filesize($a));

lstat($a);
writeInChild($a, 'aaa');
var_dump(filesize($a));
clearstatcache(false, $b);
var_dump(filesize($a));

unlink($a);
unlink($b);
rmdir($dir);
"#,
    )
    .with_script()
    .check(
        b"bool(true)\nint(1)\nint(1)\nint(1)\nint(2)\nint(2)\nint(3)\n",
        0,
    );
}

#[test]
fn std() {
    super::Case::new("streams/std.php", r#"<?php
echo "A";
fwrite(STDOUT, "B");
echo "C\n";
var_dump(get_resource_type(STDIN), get_resource_type(STDOUT), get_resource_type(STDERR));
var_dump(fwrite(STDERR, "E"));
var_dump(fwrite(STDOUT, "F"));

"#)
        .with_script()
        .check(b"ABC\nstring(6) \"stream\"\nstring(6) \"stream\"\nstring(6) \"stream\"\nEint(1)\nFint(1)\n", 0);
}

#[test]
fn stdio_redirected() {
    super::Case::new(
        "streams/stdio_redirected.php",
        r#"<?php
$stdout = tmpfile();
$stderr = tmpfile();
$code = <<<'PHP'
fwrite(STDOUT, 'output');
fwrite(STDERR, 'error');
$sizes = [fstat(STDOUT)['size'], fstat(STDERR)['size']];
$rewound = rewind(STDOUT);
$copy = stream_get_contents(STDOUT);
var_dump($sizes, $rewound, $copy);
PHP;
$process = proc_open([PHP_BINARY, '-n', '-r', $code], [1 => $stdout, 2 => $stderr], $pipes);
var_dump(proc_close($process));
rewind($stdout);
rewind($stderr);
echo stream_get_contents($stdout);
var_dump(stream_get_contents($stderr));
"#,
    )
    .with_script()
    .check(
        r#"int(0)
outputarray(2) {
  [0]=>
  int(6)
  [1]=>
  int(5)
}
bool(true)
string(6) "output"
string(5) "error"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn tcp_nodelay() {
    super::Case::new("streams/tcp_nodelay.php", r#"<?php
// socket.tcp_nodelay from the stream context reaches the connected socket
// (xp_socket.c:813); without it the option stays off.
$ctx = stream_context_create(['socket' => ['tcp_nodelay' => true]]);
$server = stream_socket_server('tcp://127.0.0.1:0');
$name = stream_socket_get_name($server, false);
$on = stream_socket_client("tcp://$name", $e, $s, 10, STREAM_CLIENT_CONNECT, $ctx);
$off = stream_socket_client("tcp://$name", $e, $s, 10, STREAM_CLIENT_CONNECT);
var_dump(socket_get_option(socket_import_stream($on), SOL_TCP, TCP_NODELAY) > 0);
var_dump(socket_get_option(socket_import_stream($off), SOL_TCP, TCP_NODELAY) > 0);
// the accepted socket inherits the listener's tcp_nodelay (xp_socket.c:867)
$srv = stream_socket_server('tcp://127.0.0.1:0', $e, $s, STREAM_SERVER_BIND | STREAM_SERVER_LISTEN, $ctx);
$c = stream_socket_client('tcp://' . stream_socket_get_name($srv, false));
$p = stream_socket_accept($srv);
var_dump(socket_get_option(socket_import_stream($p), SOL_TCP, TCP_NODELAY) > 0);
"#)
        .check(b"bool(true)\nbool(false)\nbool(true)\n", 0);
}

#[test]
fn tmpfile_read() {
    super::Case::new(
        "streams/tmpfile_read.php",
        r#"<?php
$stream = tmpfile();
$prefix = str_repeat('prefix', 2500);
$payload = str_repeat('payload', 4000);
var_dump(fwrite($stream, $prefix . $payload));

$meta = stream_get_meta_data($stream);
$path = $meta['uri'];
var_dump($meta['wrapper_type'], $meta['mode'], is_writable($path));
file_put_contents($path, 'tail', FILE_APPEND);
var_dump(fseek($stream, strlen($prefix)));
var_dump(fread($stream, strlen($payload)) === $payload, ftell($stream));
var_dump(fread($stream, 4));
fclose($stream);
var_dump(file_exists($path));

$stream = tmpfile();
$path = stream_get_meta_data($stream)['uri'];
unset($stream);
var_dump(file_exists($path));
"#,
    )
    .check(
        r#"int(43000)
string(9) "plainfile"
string(3) "r+b"
bool(true)
int(0)
bool(true)
int(43000)
string(4) "tail"
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn types() {
    super::Case::new(
        "streams/types.php",
        r#"<?php
$f = fopen(__DIR__ . "/types_tmp.txt", "w+");
$g = fopen(__DIR__ . "/types_tmp.txt", "w+");
var_dump(gettype($f));
var_dump(get_resource_type($f));
var_dump(is_resource($f));
var_dump(get_debug_type($f));
var_export($f);
echo "\n";
var_dump(serialize($f));
var_dump(json_encode($f));
var_dump(json_last_error());
var_dump($f == $f, $f === $f, $f === $g, $f !== $g);
var_dump($f == get_resource_id($f));
var_dump($f <=> get_resource_id($f));
var_dump($f <=> $g);
var_dump((string)$f === "Resource id #" . get_resource_id($f));
try { count($f); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
foreach ($f as $x) {}
$w = 0;
set_error_handler(function () use (&$w) { $w++; });
$a = [];
$a[$f] = 1;
restore_error_handler();
var_dump($w, $a[get_resource_id($f)]);
var_dump(isset($f[0]), empty($f));
var_dump(count((array)$f));
try { $f + 1; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $f++; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { get_resource_type(5); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
fclose($f);
fclose($g);
"#,
    )
    .with_script()
    .fixture(
        "streams/types_tmp.txt",
        include_bytes!("../../../../tests/cases/streams/types_tmp.txt"),
    )
    .check(
        r#"string(8) "resource"
string(6) "stream"
bool(true)
string(17) "resource (stream)"
NULL
string(4) "i:0;"
bool(false)
int(8)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
int(0)
int(-1)
bool(true)
count(): Argument #1 ($value) must be of type Countable|array, resource given

Warning: foreach() argument must be of type array|object, resource given in @SCRIPT@ on line 19
int(1)
int(1)
bool(false)
bool(false)
int(1)
Unsupported operand types: resource + int
Cannot increment resource
get_resource_type(): Argument #1 ($resource) must be of type resource, int given
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn unix_path_truncate() {
    super::Case::new("streams/unix_path_truncate.php", r#"<?php
// parse_unix_address (xp_socket.c:588): a unix path longer than sun_path
// minus its NUL is truncated with an E_NOTICE naming the caller. The bind
// itself fails (no such directory), so no socket file is left behind.
error_reporting(E_ALL);
set_error_handler(function ($errno, $msg) {
    echo $msg, "\n";
    return true;
}, E_NOTICE);
$dir = sys_get_temp_dir() . '/php-rs-no-such-dir';
stream_socket_server("unix://$dir/" . str_repeat("a", 200), $errno, $errstr);
var_dump($errno, $errstr);
"#)
        .check([if cfg!(target_os = "linux") { r#"stream_socket_server(): socket path exceeded the maximum allowed length of 107 bytes and was truncated
"# } else { r#"stream_socket_server(): socket path exceeded the maximum allowed length of 103 bytes and was truncated
"# },
r#"
Warning: stream_socket_server(): Unable to connect to unix://@ROOT@/php-rs-no-such-dir/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa (Unknown error) in Standard input code on line 11
int(0)
string(0) ""
"#].concat().as_bytes(), 0);
}

#[test]
fn unknown_wrapper_dotdot() {
    super::Case::new("streams/unknown_wrapper_dotdot.php", r#"<?php
// bug76857: a scheme no wrapper claims falls back to the plain-files wrapper,
// which expands the whole URL against the cwd (filestat.c:768,
// plain_wrapper.c:1168), so `..` climbs back out of `host/`.
$dir = sys_get_temp_dir() . '/b76857_' . getmypid();
@mkdir($dir);
file_put_contents("$dir/data.txt", 'test data');
chdir($dir);
var_dump(file_exists('foobar://host/../../data.txt'));
var_dump(file_get_contents('foobar://host/../../data.txt', false, null, 0, 10));
// one `..` only pops `host`, leaving `<cwd>/foobar:/data.txt`
var_dump(file_exists('foobar://host/../data.txt'));
chdir(sys_get_temp_dir());
unlink("$dir/data.txt");
rmdir($dir);
"#)
        .check(r#"
Warning: file_exists(): Unable to find the wrapper "foobar" - did you forget to enable it when you configured PHP? in Standard input code on line 9
bool(true)

Warning: file_get_contents(): Unable to find the wrapper "foobar" - did you forget to enable it when you configured PHP? in Standard input code on line 10
string(9) "test data"

Warning: file_exists(): Unable to find the wrapper "foobar" - did you forget to enable it when you configured PHP? in Standard input code on line 12
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn user_wrapper_meta() {
    super::Case::new(
        "streams/user_wrapper_meta.php",
        r#"<?php
// userspace.c:1066-1266: unlink/rename/mkdir/rmdir/stream_metadata run on a
// fresh instance of the wrapper class; a missing method warns and only a bool
// return counts.
class W
{
    public $context;

    function unlink($u)
    {
        echo "unlink($u)\n";
        return true;
    }

    function mkdir($d, $m, $o)
    {
        echo "mkdir($d,$m,$o)\n";
        return true;
    }

    function rmdir($d, $o)
    {
        echo "rmdir($d,$o)\n";
        return true;
    }

    function rename($a, $b)
    {
        echo "rename($a,$b)\n";
        return true;
    }

    function stream_metadata($p, $o, $v)
    {
        echo "meta($p,$o,", json_encode($v), ")\n";
        return true;
    }
}
stream_wrapper_register('mw', 'W');
var_dump(unlink('mw://a'));
var_dump(mkdir('mw://d', 0700, true));
var_dump(rmdir('mw://d'));
var_dump(rename('mw://a', 'mw://b'));
var_dump(touch('mw://t', 1000));
var_dump(touch('mw://t'));

class N
{
    public $context;
}
stream_wrapper_register('nn', 'N');
var_dump(unlink('nn://a'));
var_dump(mkdir('nn://d'));
var_dump(rmdir('nn://d'));
var_dump(rename('nn://a', 'nn://b'));
var_dump(touch('nn://t'));
"#,
    )
    .check(
        r#"unlink(mw://a)
bool(true)
mkdir(mw://d,448,9)
bool(true)
rmdir(mw://d,8)
bool(true)
rename(mw://a,mw://b)
bool(true)
meta(mw://t,1,[1000,1000])
bool(true)
meta(mw://t,1,[])
bool(true)

Warning: unlink(): N::unlink is not implemented! in Standard input code on line 52
bool(false)

Warning: mkdir(): N::mkdir is not implemented! in Standard input code on line 53
bool(false)

Warning: rmdir(): N::rmdir is not implemented! in Standard input code on line 54
bool(false)

Warning: rename(): N::rename is not implemented! in Standard input code on line 55
bool(false)

Warning: touch(): N::stream_metadata is not implemented! in Standard input code on line 56
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn user_wrapper_url_gate() {
    super::Case::new("streams/user_wrapper_url_gate.php", r#"<?php
// stream_wrapper_register's PHP_STREAM_IS_URL bit and PG(in_user_include)
// (userspace.c:305, streams.c:2161). Differential: output paths are elided.
class u {
    public $context;
    public $data = '<?php echo "hi\n";';
    public $pos = 0;
    public function stream_open($path, $mode, $options, &$opened_path) {
        if (strpos($path, 'nested://') === 0) {
            // a local wrapper opened from an include may not fetch a URL
            return (bool) @fopen('url://x', 'r');
        }
        $this->pos = 0;
        return true;
    }
    public function stream_read($n) {
        $r = substr($this->data, $this->pos, $n);
        $this->pos += strlen($r);
        return $r;
    }
    public function stream_eof() { return $this->pos >= strlen($this->data); }
    public function stream_seek($o, $w) { return false; }
    public function url_stat($path, $flags) { return false; }
}
stream_wrapper_register('url', 'u', STREAM_IS_URL);
stream_wrapper_register('local', 'u');
stream_wrapper_register('nested', 'u');

// allow_url_fopen=1 and allow_url_include=0 here: a URL wrapper opened by a
// plain file_get_contents works, but by an include it is blocked
var_dump(@file_get_contents('url://x'));
echo "---\n";
var_dump(@file_get_contents('local://x'));
echo "---\n";
// shortcut: php also warns "stream_set_option is not implemented" and
// "stream_stat is not implemented" for a stream opened by include; that pair
// is not modelled, so the include is silenced to keep this case about gating
@include 'local://x';
echo "---\n";
include 'url://x';
echo "---\n";
// inside local's stream_open, a URL open during the include is blocked
include 'nested://x';
echo "done\n";
"#)
        .check(r#"string(18) "<?php echo "hi\n";"
---
string(18) "<?php echo "hi\n";"
---
hi
---

Warning: include(): url:// wrapper is disabled in the server configuration by allow_url_include=0 in Standard input code on line 40

Warning: include(url://x): Failed to open stream: no suitable wrapper could be found in Standard input code on line 40

Warning: include(): Failed opening 'url://x' for inclusion (include_path='.:') in Standard input code on line 40
---

Warning: include(nested://x): Failed to open stream: "u::stream_open" call failed in Standard input code on line 43

Warning: include(): Failed opening 'nested://x' for inclusion (include_path='.:') in Standard input code on line 43
done
"#.as_bytes(), 0);
}

#[test]
fn wrapper_unregister_file() {
    super::Case::new("streams/wrapper_unregister_file.php", r#"<?php
// streams.c:2043, 2108: with the file wrapper gone, file:// reports the
// missing wrapper, the disabled wrapper, then no suitable wrapper
var_dump(stream_wrapper_unregister("file"));
var_dump(fopen("file://" . __FILE__, "r"));
var_dump(stream_wrapper_restore("file"));
$f = fopen("file://" . __FILE__, "r");
var_dump(is_resource($f));
fclose($f);
"#)
        .with_script()
        .check(r#"bool(true)

Warning: fopen(): Unable to find the wrapper "file" - did you forget to enable it when you configured PHP? in @SCRIPT@ on line 5

Warning: fopen(): file:// wrapper is disabled in the server configuration in @SCRIPT@ on line 5

Warning: fopen(file://@SCRIPT@): Failed to open stream: no suitable wrapper could be found in @SCRIPT@ on line 5
bool(false)
bool(true)
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn wrappers() {
    super::Case::new("streams/wrappers.php", r#"<?php
// php://memory, php://temp, php://output, php://fd, data://, file://

// php://memory round trip with seek
$m = fopen('php://memory', 'w+');
fwrite($m, "hello world");
var_dump(ftell($m));
fseek($m, 0);
var_dump(fread($m, 5), ftell($m));
fseek($m, 0, SEEK_END);
var_dump(ftell($m));
var_dump(fread($m, 20));
fseek($m, 6);
var_dump(fgets($m));
fclose($m);

// truncate semantics
$m = fopen('php://memory', 'w+');
fwrite($m, "0123456789");
var_dump(ftruncate($m, 4));
fseek($m, 0);
var_dump(stream_get_contents($m));
var_dump(ftruncate($m, 12));
fseek($m, 0);
var_dump(bin2hex(stream_get_contents($m)));
fclose($m);

// php://temp under the spill threshold
$t = fopen('php://temp', 'w+');
fwrite($t, str_repeat('a', 100));
fseek($t, 0);
var_dump(strlen(stream_get_contents($t)));
var_dump(fclose($t));

// php://temp with an explicit tiny maxmemory also stays in memory
$t = fopen('php://temp/maxmemory:64', 'w+');
fwrite($t, "short");
fseek($t, 0);
var_dump(stream_get_contents($t));
fclose($t);

// php://output goes to the output buffer
$o = fopen('php://output', 'w');
fwrite($o, "via-output\n");
fclose($o);

// php://stdout / php://stderr write
$so = fopen('php://stdout', 'w');
fwrite($so, "via-stdout\n");
fclose($so);

// php://stdin is not writable here (but opens fine)
$si = fopen('php://stdin', 'r');
var_dump(is_resource($si));
fclose($si);

// data:// base64 and plain
$d = fopen('data://text/plain;base64,aGVsbG8=', 'r');
var_dump(stream_get_contents($d));
fclose($d);
$d = fopen('data://text/plain,hi%20there+you', 'r');
var_dump(stream_get_contents($d));
fclose($d);

// file:// absolute path
$f = fopen('file://' . __FILE__, 'r');
var_dump(is_resource($f));
fclose($f);

// file:// relative path is rejected
var_dump(fopen('file://relative.php', 'r'));

// unknown wrapper warning
var_dump(fopen("bad://foo", "r"));

// bad php:// url
var_dump(fopen("php://nosuchthing", "r"));

// php://fd dup of stdout
$fd = fopen('php://fd/' . (int)STDOUT, 'w');
var_dump(is_resource($fd));
fclose($fd);

// fopen mode errors on real files
var_dump(@fopen(__FILE__, 'z'));

// writing and re-reading a php://memory stream opened "r+" then rewound
$m = fopen('php://memory', 'r+');
fwrite($m, "abc");
rewind($m);
var_dump(stream_get_contents($m));
fclose($m);

// stream_resolve_include_path: include_path entries, then the script's own
// directory; a protocol never resolves through realpath (fopen_wrappers.c).
$d = sys_get_temp_dir() . '/php-rs-rip';
@mkdir($d);
@mkdir("$d/nested");
file_put_contents("$d/file", 'x');
file_put_contents("$d/nested/file", 'y');
set_include_path("$d:$d/nested");
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path('file')));
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path('nested/file')));
var_dump(stream_resolve_include_path('missing'));
set_include_path("$d/nested:$d");
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path('file')));
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path("file://$d/file")));
var_dump(stream_resolve_include_path('php://stdin'));
var_dump(stream_resolve_include_path(''));
unlink("$d/file");
unlink("$d/nested/file");
rmdir("$d/nested");
rmdir($d);

// glob:// lists the basenames its pattern matched (glob_wrapper.c:122)
$g = sys_get_temp_dir() . '/php-rs-glob';
@mkdir($g);
touch("$g/a.txt");
touch("$g/b.php");
$cwd = getcwd();
chdir($g);
var_dump(scandir('glob://*'));
var_dump(scandir('glob://*.php'));
var_dump(scandir('glob://nomatch*'));
chdir($cwd);
var_dump(scandir('glob://' . $g . '/*.txt'));
unlink("$g/a.txt");
unlink("$g/b.php");
rmdir($g);
"#)
        .with_script()
        .check(r#"int(11)
string(5) "hello"
int(5)
int(11)
string(0) ""
string(5) "world"
bool(true)
string(4) "0123"
bool(true)
string(24) "303132330000000000000000"
int(100)
bool(true)
string(5) "short"
via-output
via-stdout
bool(true)
string(5) "hello"
string(12) "hi there you"
bool(true)

Warning: fopen(): Remote host file access not supported, file://relative.php in @SCRIPT@ on line 71

Warning: fopen(file://relative.php): Failed to open stream: no suitable wrapper could be found in @SCRIPT@ on line 71
bool(false)

Warning: fopen(): Unable to find the wrapper "bad" - did you forget to enable it when you configured PHP? in @SCRIPT@ on line 74

Warning: fopen(bad://foo): Failed to open stream: No such file or directory in @SCRIPT@ on line 74
bool(false)

Warning: fopen(): Invalid php:// URL specified in @SCRIPT@ on line 77

Warning: fopen(php://nosuchthing): Failed to open stream: operation failed in @SCRIPT@ on line 77
bool(false)
bool(true)
bool(false)
string(3) "abc"
string(6) "D/file"
string(13) "D/nested/file"
bool(false)
string(13) "D/nested/file"
string(6) "D/file"
bool(false)
string(@LEN18@) "@ROOT@/php-rs-rip/nested"
array(2) {
  [0]=>
  string(5) "a.txt"
  [1]=>
  string(5) "b.php"
}
array(1) {
  [0]=>
  string(5) "b.php"
}
array(0) {
}
array(1) {
  [0]=>
  string(5) "a.txt"
}
"#.as_bytes(), 0);
}

#[test]
fn write_failure() {
    super::Case::new(
        "streams/write_failure.php",
        r#"<?php
// Writing to a pipe whose reader is gone fails with EPIPE inside the write op.
// "true" exits immediately, so the reader end is closed before we write.
$h = popen("true", "w");
usleep(200000);
var_dump(fwrite($h, "hello"));
var_dump(fwrite($h, str_repeat("x", 20000)));
var_dump(fflush($h));
var_dump(fclose($h));

// A stream opened for reading has an fd the write op cannot use: EBADF.
$path = __DIR__ . "/write_fail_tmp.txt";
file_put_contents($path, "abcdef");
$r = fopen($path, "r");
var_dump(fwrite($r, "abc"));
var_dump(fwrite($r, str_repeat("y", 100)));
var_dump(fprintf($r, "%s", "zz"));
fclose($r);
unlink($path);

// The RFC2397 ops have no write at all, which is the other notice.
$d = fopen("data://text/plain,hi", "r");
var_dump(fwrite($d, "abc"));
fclose($d);

// php://memory in "r" mode fails silently, but a zero-length write succeeds.
$m = fopen("php://memory", "r");
var_dump(fwrite($m, "abc"));
var_dump(fwrite($m, ""));
fclose($m);
"#,
    )
    .with_script()
    .check(
        r#"
Notice: fwrite(): Write of 5 bytes failed with errno=32 Broken pipe in @SCRIPT@ on line 6
bool(false)

Notice: fwrite(): Write of 20000 bytes failed with errno=32 Broken pipe in @SCRIPT@ on line 7
bool(false)
bool(true)
bool(true)

Notice: fwrite(): Write of 3 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 15
bool(false)

Notice: fwrite(): Write of 100 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 16
bool(false)

Notice: fprintf(): Write of 2 bytes failed with errno=9 Bad file descriptor in @SCRIPT@ on line 17
int(2)

Notice: fwrite(): Stream is not writable in @SCRIPT@ on line 23
bool(false)
bool(false)
int(0)
"#
        .as_bytes(),
        0,
    );
}
