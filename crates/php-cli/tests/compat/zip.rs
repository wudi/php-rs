#[cfg(feature = "ext-zip")]
#[test]
fn addfile() {
    super::Case::new(
        "zip/addfile.php",
        r#"<?php
// addFile / replaceFile / getArchiveIndex-ish helpers, comments, encryption
// setters with no password, cancel/progress callback registration
$d = sys_get_temp_dir() . '/php-rs-zip-addfile';
@mkdir($d);
file_put_contents("$d/src.txt", 'source data');
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE));
var_dump($zip->addFile("$d/src.txt", 'renamed.txt'));
var_dump($zip->addFile("$d/missing.txt"));
var_dump($zip->addFile("$d/src.txt", 'renamed.txt', 0, 3));
var_dump($zip->numFiles);
var_dump($zip->setCommentName('renamed.txt', 'entry comment'));
var_dump($zip->setArchiveComment('archive comment'));
var_dump($zip->setCompressionName('renamed.txt', ZipArchive::CM_STORE));
var_dump($zip->close());

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->getFromName('renamed.txt'));
var_dump($zip->getCommentName('renamed.txt'));
var_dump($zip->getArchiveComment());
var_dump($zip->getStream('renamed.txt') !== false);
$zip->close();

// replaceFile on a fresh archive fails; on an existing entry works
$zip = new ZipArchive;
$zip->open($f);
var_dump($zip->replaceFile("$d/src.txt", 0));
var_dump($zip->close());

// register*Callback return values (never invoked without writes)
$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->registerProgressCallback(0.0, function ($r) {}));
var_dump($zip->registerCancelCallback(function () { return 0; }));
$zip->close();

foreach (['a.zip','src.txt'] as $n) @unlink("$d/$n");
@rmdir($d);
"#,
    )
    .check(
        r#"bool(true)
bool(true)

Warning: ZipArchive::addFile(): No such file or directory in Standard input code on line 13
bool(false)
bool(true)
int(1)
bool(true)
bool(true)
bool(true)
bool(true)
string(3) "sou"
string(13) "entry comment"
string(15) "archive comment"
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn archive() {
    super::Case::new(
        "zip/archive.php",
        r#"<?php
// ZipArchive create/add/close/read round trip (libzip FFI)
$d = sys_get_temp_dir() . '/php-rs-zip-arch';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE));
var_dump($zip->addFromString('dir/file.txt', "hello\nworld\n"));
var_dump($zip->addEmptyDir('empty-dir'));
var_dump($zip->addFromString('overwrite.txt', 'v1'));
var_dump($zip->addFromString('overwrite.txt', 'v2', ZipArchive::FL_OVERWRITE));
var_dump($zip->numFiles);
var_dump($zip->getStream('overwrite.txt') === false);
var_dump($zip->close());

// read back
$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::RDONLY));
var_dump($zip->numFiles);
var_dump($zip->getNameIndex(0));
var_dump($zip->getFromName('dir/file.txt'));
var_dump($zip->getFromIndex(1));
var_dump($zip->locateName('DIR/FILE.TXT', ZipArchive::FL_NOCASE));
var_dump($zip->count());
$fp = $zip->getStream('dir/file.txt');
var_dump(stream_get_contents($fp));
fclose($fp);
$st = $zip->statName('dir/file.txt');
var_dump($st['name'], $st['size']);
var_dump($zip->comment);
var_dump($zip->close());

// append mode
$zip = new ZipArchive;
var_dump($zip->open($f));
var_dump($zip->addFromString('later.txt', 'later'));
var_dump($zip->close());
$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->getFromName('later.txt'));
$zip->close();

// errors: missing entry, missing file
var_dump($zip->getFromName('nope'));
var_dump($zip->open("$d/never-exists.zip", ZipArchive::RDONLY));
$bad = new ZipArchive;
var_dump($bad->addFromString('x', 'y'));
$bad2 = new ZipArchive;
var_dump($bad2->open('', ZipArchive::CREATE));

foreach (['a.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(3)
bool(false)
bool(true)
bool(true)
int(3)
string(12) "dir/file.txt"
string(12) "hello
world
"
string(0) ""
int(0)
int(3)
string(12) "hello
world
"
string(12) "dir/file.txt"
int(12)
string(0) ""
bool(true)
bool(true)
bool(true)
bool(true)
string(5) "later"

Fatal error: Uncaught ValueError: Invalid or uninitialized Zip object in Standard input code:46
Stack trace:
#0 Standard input code(46): ZipArchive->getFromName('nope')
#1 {main}
  thrown in Standard input code on line 46
"#
        .as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn close_reentry() {
    super::Case::new(
        "zip/close_reentry.php",
        r#"<?php
// requires: zip
// ZIP callbacks and close warnings can reenter the archive.
$path = tempnam(sys_get_temp_dir(), 'zip-close-reentry-');
unlink($path);
$source = $path . '.txt';

foreach (['close', 'open', 'destruct'] as $operation) {
    $zip = new ZipArchive();
    $zip->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $zip->addFromString('entry.txt', str_repeat('x', 10000));
    $weak = WeakReference::create($zip);
    $zip->registerProgressCallback(0.0, static function () use ($weak, $operation) {
        static $ran = false;
        if ($ran) {
            return;
        }
        $ran = true;
        $archive = $weak->get();
        echo $operation, ': ', $archive->count(), "\n";
        foreach (['deleteIndex', 'getStreamIndex'] as $method) {
            try {
                $archive->$method(0);
            } catch (Error $e) {
                echo $method, ': ', $e->getMessage(), "\n";
            }
        }
    });
    if ($operation === 'close') {
        var_dump($zip->close());
    } elseif ($operation === 'open') {
        var_dump($zip->open($path));
        $zip->close();
    } else {
        unset($zip);
        var_dump($weak->get());
    }
}

foreach ([false, true] as $destroy) {
    file_put_contents($source, 'contents');
    $zip = new ZipArchive();
    $zip->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $zip->addFile($source, 'missing.txt');
    unlink($source);
    $weak = WeakReference::create($zip);
    set_error_handler(static function () use ($weak) {
        try {
            $weak->get()->close();
        } catch (Error $e) {
            echo $e->getMessage(), "\n";
        }
        return true;
    });
    if ($destroy) {
        unset($zip);
        var_dump($weak->get());
    } else {
        var_dump($zip->close());
    }
    restore_error_handler();
}
unlink($path);
"#,
    )
    .check(
        r#"close: 1
deleteIndex: Already being closed
getStreamIndex: Already being closed
bool(true)
open: 1
deleteIndex: Already being closed
getStreamIndex: Already being closed
bool(true)
destruct: 1
deleteIndex: Already being closed
getStreamIndex: Already being closed
NULL
Already being closed
bool(false)
Already being closed
NULL
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn close_semantics() {
    super::Case::new(
        "zip/close_semantics.php",
        r#"<?php
// close(): empty archives are deleted (bug_gh8781), stat cache is cleared,
// close is idempotent-ish, error status after failed close
$d = sys_get_temp_dir() . '/php-rs-zip-close';
@mkdir($d);
$f = "$d/a.zip";

// an empty file + CREATE|OVERWRITE is deleted at close
touch($f);
var_dump(is_file($f));
$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->close();
var_dump(is_file($f));

// filesize on the archive right after close is not served from a stale cache
$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE);
$zip->addFromString('x', str_repeat('y', 100));
var_dump($zip->close());
clearstatcache();
var_dump(filesize($f) > 100);

// double close: the second is a no-op returning true (object detached)
$zip = new ZipArchive;
$zip->open($f);
var_dump($zip->close());
var_dump($zip->close());
var_dump($zip->status);

// open twice: the first archive is closed implicitly
$z1 = new ZipArchive;
$z1->open($f);
$z1->addFromString('a', '1');
var_dump($z1->open($f));
$z1->close();

// EXCL refuses to overwrite
$f2 = "$d/b.zip";
@unlink($f2);
$z2 = new ZipArchive;
var_dump($z2->open($f2, ZipArchive::CREATE | ZipArchive::EXCL));
$z2->close();
$z3 = new ZipArchive;
var_dump($z3->open($f2, ZipArchive::CREATE | ZipArchive::EXCL));
$z3->close();

foreach (['a.zip','b.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
"#,
    )
    .check(
        r#"bool(true)
bool(false)
bool(true)
bool(true)
bool(true)

Fatal error: Uncaught ValueError: Invalid or uninitialized Zip object in Standard input code:28
Stack trace:
#0 Standard input code(28): ZipArchive->close()
#1 {main}
  thrown in Standard input code on line 28
"#
        .as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn errors() {
    super::Case::new(
        "zip/errors.php",
        r#"<?php
// error paths: ZPP errors, status after failures, constants exist
var_dump(ZipArchive::CREATE, ZipArchive::OVERWRITE, ZipArchive::RDONLY, ZipArchive::ER_EXISTS);
var_dump(defined('ZipArchive::ER_OPEN'), defined('ZipArchive::FL_OVERWRITE'));
var_dump(ZipArchive::CM_STORE, ZipArchive::CM_DEFLATE);

$zip = new ZipArchive;
// uninitialized object errors
var_dump(@$zip->getNameIndex(0));
var_dump(@$zip->deleteIndex(0));
var_dump(@$zip->unchangeAll());
var_dump(@$zip->setCommentName('x', 'y'));
var_dump(@$zip->getStream('x'));

// empty name
var_dump($zip->open('', ZipArchive::CREATE));

$d = sys_get_temp_dir() . '/php-rs-zip-err';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);
$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE));
var_dump($zip->addFromString('x.txt', 'x'));
var_dump($zip->deleteName('nope'));
var_dump($zip->deleteName('x.txt'));
var_dump($zip->numFiles);
var_dump($zip->close());
// opening a non-zip file
file_put_contents($f, 'not a zip');
$z2 = new ZipArchive;
var_dump($z2->open($f, ZipArchive::RDONLY));
var_dump($z2->getStatusString());
$z2->close();
var_dump($z2->status);

@unlink($f);
@rmdir($d);
"#,
    )
    .check(
        r#"int(1)
int(8)
int(16)
int(10)
bool(true)
bool(true)
int(0)
int(8)

Fatal error: Uncaught ValueError: Invalid or uninitialized Zip object in Standard input code:9
Stack trace:
#0 Standard input code(9): ZipArchive->getNameIndex(0)
#1 {main}
  thrown in Standard input code on line 9
"#
        .as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn extract() {
    super::Case::new(
        "zip/extract.php",
        r#"<?php
// extractTo: dir entries, nested paths, overwrite behavior, selected entries
$d = sys_get_temp_dir() . '/php-rs-zip-extract';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);
$wd = "$d/out";
@mkdir($wd);

$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('plain.txt', 'plain');
$zip->addFromString('sub/deep/nested.txt', "nested\n");
$zip->addEmptyDir('dir-entry/');
$zip->addFromString('sub/overwrite.txt', 'old');
$zip->close();

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->extractTo($wd));
var_dump(is_dir("$wd/dir-entry"));
var_dump(file_get_contents("$wd/sub/deep/nested.txt"));
var_dump(file_get_contents("$wd/plain.txt"));

// extract one entry only
$d2 = "$d/out2";
@mkdir($d2);
var_dump($zip->extractTo($d2, 'plain.txt'));
var_dump(file_exists("$d2/plain.txt"), file_exists("$d2/sub/deep/nested.txt"));

// array with a bad entry: extractTo stops but keeps going past valid ones?
$d3 = "$d/out3";
@mkdir($d3);
var_dump($zip->extractTo($d3, ['plain.txt', 'no-such.txt', 'sub/deep/nested.txt']));
var_dump(file_exists("$d3/plain.txt"), file_exists("$d3/sub/deep/nested.txt"));

// overwrite: extracting over an existing file replaces contents
var_dump(file_get_contents("$wd/sub/overwrite.txt"));
$zip->close();

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
$zip->addFromString('sub/overwrite.txt', 'new', ZipArchive::FL_OVERWRITE);
$zip->close();

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
$d4 = "$d/out4";
@mkdir($d4);
$zip->extractTo($d4);
var_dump(file_get_contents("$d4/sub/overwrite.txt"));
// extractTo into a nonexistent dir warns
var_dump(@$zip->extractTo("$d/nope/deeper"));
var_dump($zip->close());

function rrmdir($p) {
    if (is_dir($p)) {
        foreach (scandir($p) as $e) {
            if ($e === '.' || $e === '..') continue;
            $c = "$p/$e";
            is_dir($c) ? rrmdir($c) : @unlink($c);
        }
        @rmdir($p);
    }
}
rrmdir($d);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
string(7) "nested
"
string(5) "plain"
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
string(3) "old"
string(3) "old"
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn fiber_callback_release() {
    super::Case::new(
        "zip/fiber_callback_release.php",
        r#"<?php
// requires: zip

// The stream can outlive the Fiber that registered the archive callback.
function release_archive(bool $explicit): void {
    $path = tempnam(sys_get_temp_dir(), 'zip-fiber-');
    try {
        $zip = new ZipArchive();
        $zip->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
        $zip->addFromString('old', 'old');
        $zip->close();
        $zip->open($path);
        $stream = $zip->getStream('old');
        $zip->addFromString('new', str_repeat('new', 1000));
        $register = new Fiber(static function () use ($zip) {
            $zip->registerProgressCallback(0.0, static function (float $progress): void {
                if ($progress === 0.0) {
                    echo "progress\n";
                }
            });
        });
        $register->start();
        unset($register, $zip);
        echo "before stream release\n";
        if ($explicit) {
            fclose($stream);
        } else {
            unset($stream);
        }
        echo "after stream release\n";
    } finally {
        unlink($path);
    }
}
release_archive(true);
release_archive(false);
"#,
    )
    .check(
        r#"before stream release
progress
after stream release
before stream release
progress
after stream release
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn glob() {
    super::Case::new("zip/glob.php", r#"<?php
// addGlob / addPattern: options, open_basedir rejection, patterns
$d = sys_get_temp_dir() . '/php-rs-zip-glob';
@mkdir($d);
@mkdir("$d/sub");
file_put_contents("$d/one.txt", 'one');
file_put_contents("$d/two.log", 'two');
file_put_contents("$d/sub/three.txt", 'three');
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE));
var_dump($zip->addGlob("$d/*.txt", 0, ['add_path' => 'base/']));
var_dump($zip->numFiles);
var_dump($zip->getNameIndex(0));

// options: remove_all_path + pattern via addPattern
$z2 = new ZipArchive;
$f2 = "$d/b.zip";
@unlink($f2);
$z2->open($f2, ZipArchive::CREATE | ZipArchive::OVERWRITE);
var_dump($z2->addPattern('/\.txt$/', "$d/", ['remove_all_path' => true]));
var_dump($z2->numFiles);
$z2->close();

// empty result set is an empty array, not false
$z3 = new ZipArchive;
$f3 = "$d/c.zip";
@unlink($f3);
$z3->open($f3, ZipArchive::CREATE | ZipArchive::OVERWRITE);
var_dump($z3->addGlob("$d/*.nomatch", 0, []));
$z3->close();

// open_basedir rejection warns and returns false
$z4 = new ZipArchive;
$f4 = "$d/d.zip";
@unlink($f4);
$z4->open($f4, ZipArchive::CREATE | ZipArchive::OVERWRITE);
ini_set('open_basedir', '/nonexistent-php-rs-dir');
var_dump($z4->addGlob("$d/*.txt", 0, []));
ini_set('open_basedir', '');
$z4->close();

foreach (['a.zip','b.zip','c.zip','d.zip','one.txt','two.log'] as $n) @unlink("$d/$n");
@unlink("$d/sub/three.txt");
@rmdir("$d/sub");
@rmdir($d);
"#)
        .check(r#"bool(true)
array(1) {
  [0]=>
  string(@LEN24@) "@ROOT@/php-rs-zip-glob/one.txt"
}
int(1)
string(@LEN29@) "base/@ROOT@/php-rs-zip-glob/one.txt"
array(1) {
  [0]=>
  string(@LEN25@) "@ROOT@/php-rs-zip-glob//one.txt"
}
int(1)
array(0) {
}

Warning: ZipArchive::addGlob(): open_basedir restriction in effect. File(@ROOT@/php-rs-zip-glob/one.txt) is not within the allowed path(s): (/nonexistent-php-rs-dir) in Standard input code on line 41
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-zip")]
#[test]
fn progress() {
    super::Case::new("zip/progress.php", r#"<?php
// the progress callback fires at close with 0 and 1 (gh18431 regression)
$d = sys_get_temp_dir() . '/php-rs-zip-progress';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$states = [];
$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE));
var_dump($zip->registerProgressCallback(0.5, function (float $r) use (&$states) { $states[] = $r; }));
var_dump($zip->registerProgressCallback(0.5, function (float $r) use (&$states) { $states[] = $r * 10; }));
var_dump($zip->addFromString('foo', 'entry #1'));
var_dump($zip->close());
var_dump($states);

// cancel callback: return 0 lets the write proceed
$f2 = "$d/b.zip";
@unlink($f2);
$zip = new ZipArchive;
$zip->open($f2, ZipArchive::CREATE);
var_dump($zip->registerCancelCallback(function () { return 0; }));
var_dump($zip->addFromString('bar', 'x'));
var_dump($zip->close());

// a cancel callback throwing aborts the close with the exception
$f3 = "$d/c.zip";
@unlink($f3);
$zip = new ZipArchive;
$zip->open($f3, ZipArchive::CREATE);
$zip->registerCancelCallback(function () { throw new RuntimeException('cancel!'); });
$zip->addFromString('baz', 'y');
try {
    $zip->close();
    echo "no exception\n";
} catch (RuntimeException $e) {
    echo 'caught: ', $e->getMessage(), "\n";
}

foreach (['a.zip','b.zip','c.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
"#)
        .check(r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
array(2) {
  [0]=>
  float(0)
  [1]=>
  float(10)
}
bool(true)
bool(true)
bool(true)

Warning: ZipArchive::close(): Operation cancelled in Standard input code on line 34
caught: cancel!
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-zip")]
#[test]
fn weakref() {
    super::Case::new("zip/weakref.php", r#"<?php
// WeakReference basics + the gh23276 shape: an archive outlived by its stream
$d = sys_get_temp_dir() . '/php-rs-zip-weak';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$o = new stdClass;
$w = WeakReference::create($o);
var_dump($w->get() === $o);
unset($o);
var_dump($w->get());

class Holder extends ZipArchive {
    public $stream;
}
$zip = new Holder;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('entry.txt', 'contents');
$zip->close();
$zip->open($f, ZipArchive::RDONLY);
$zip->stream = $zip->getStream('entry.txt');
$ref = WeakReference::create($zip);
unset($zip);
var_dump($ref->get());
var_dump(stream_get_contents($ref->get()->stream));
fclose($ref->get()->stream);
$ref->get()->close();

try {
    new WeakReference;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

foreach (['a.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
"#)
        .check(r#"bool(true)
NULL
NULL

Warning: Attempt to read property "stream" on null in Standard input code on line 26

Fatal error: Uncaught TypeError: stream_get_contents(): Argument #1 ($stream) must be of type resource, null given in Standard input code:26
Stack trace:
#0 Standard input code(26): stream_get_contents(NULL)
#1 {main}
  thrown in Standard input code on line 26
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-zip")]
#[test]
fn zip_stream() {
    super::Case::new(
        "zip/zip_stream.php",
        r#"<?php
// zip:// stream wrapper: read, seek, stat, metadata, append via stream
$d = sys_get_temp_dir() . '/php-rs-zip-stream';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('a.txt', '0123456789');
$zip->addFromString('b.bin', "binary\0data\nhere");
$zip->close();

$fp = fopen("zip://$f#a.txt", 'rb');
var_dump(stream_get_contents($fp));
rewind($fp);
var_dump(fread($fp, 3));
var_dump(fseek($fp, -2, SEEK_END), ftell($fp));
var_dump(fgets($fp));
var_dump(fstat($fp)['size'] ?? 'no-size');
var_dump(stream_get_meta_data($fp)['wrapper_type']);
fclose($fp);

// binary-safe read with NUL bytes
$fp = fopen("zip://$f#b.bin", 'rb');
var_dump(bin2hex(stream_get_contents($fp)));
fclose($fp);

// missing entry: warning + false
$fp = @fopen("zip://$f#nope.txt", 'rb');
var_dump($fp);
var_dump(file_get_contents("zip://$f#a.txt"));
var_dump(@filesize("zip://$f#a.txt"));

// writing into the archive through the wrapper (append)
$fp = @fopen("zip://$f#a.txt", 'ab');
var_dump($fp);
if ($fp) fclose($fp);

// copies via copy() and file_get_contents on the wrapper
var_dump(copy("zip://$f#a.txt", "$d/copy.txt"));
var_dump(file_get_contents("$d/copy.txt"));

foreach (['a.zip', 'copy.txt'] as $n) @unlink("$d/$n");
@rmdir($d);
"#,
    )
    .check(
        r#"string(10) "0123456789"
string(3) "012"
int(0)
int(8)
string(2) "89"
int(10)
string(11) "zip wrapper"
string(32) "62696e61727900646174610a68657265"
bool(false)
string(10) "0123456789"
bool(false)
bool(false)
bool(true)
string(10) "0123456789"
"#
        .as_bytes(),
        0,
    );
}
