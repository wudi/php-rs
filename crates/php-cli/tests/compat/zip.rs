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
// ZipArchive create/add/close/read round trip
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

#[cfg(feature = "ext-zip")]
#[test]
fn codecs() {
    super::Case::new(
        "zip/codecs.php",
        r#"<?php
// requires: zip
// Each payload is checked independently of the compressed size and random salt.
$file = sys_get_temp_dir() . '/php-rs-codecs-' . getmypid() . '.zip';
$zip = new ZipArchive;
var_dump($zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE));
$entries = [];
foreach ([0, 8, 12, 14, 93, 95] as $method) {
    if (!ZipArchive::isCompressionMethodSupported($method)) continue;
    foreach ([0, 1, 257, 258, 259] as $encryption) {
        if (!ZipArchive::isEncryptionMethodSupported($encryption)) continue;
        $name = "data/$method-$encryption";
        $bytes = str_repeat("abc\0$name\xff", 47);
        $entries[$name] = [$method, $encryption, $bytes];
        $zip->addFromString($name, $bytes);
        $zip->setCompressionName($name, $method, 2);
        if ($encryption) $zip->setEncryptionName($name, $encryption, 'secret');
    }
}
var_dump($zip->close(), $zip->open($file));
var_dump($zip->getFromName('data/8-259'), $zip->status === ZipArchive::ER_NOPASSWD);
$zip->setPassword('wrong');
var_dump($zip->getFromName('data/8-259'), $zip->status === ZipArchive::ER_WRONGPASSWD);
// A directory-only update must preserve encrypted data without a password.
$raw = $zip->getFromName('data/8-259', 512, ZipArchive::FL_ENCRYPTED);
$zip->setArchiveComment('unchanged payloads');
$zip->setCommentName('data/8-259', 'encrypted');
var_dump($zip->close(), $zip->open($file, ZipArchive::RDONLY));
var_dump($zip->getArchiveComment(), $zip->getCommentName('data/8-259'));
var_dump(is_string($raw) && $raw === $zip->getFromName('data/8-259', 512, ZipArchive::FL_ENCRYPTED));
$zip->setPassword('secret');
foreach ($entries as $name => [$method, $encryption, $bytes]) {
    $stat = $zip->statName($name);
    if ($stat['comp_method'] !== $method || $stat['encryption_method'] !== $encryption ||
        $stat['crc'] !== crc32($bytes) || $zip->getFromName($name) !== $bytes) echo "failed $name\n";
}
$ctx = stream_context_create(['zip' => ['password' => 'secret']]);
var_dump(file_get_contents("zip://$file#data/8-259", false, $ctx) === $entries['data/8-259'][2]);
var_dump($zip->close());
unlink($file);
"#,
    )
    .check(r#"bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
string(18) "unchanged payloads"
string(9) "encrypted"
bool(true)
bool(true)
bool(true)
"#.as_bytes(),0);
}

#[cfg(feature = "ext-zip")]
#[test]
fn commit_callbacks() {
    super::Case::new(
        "zip/commit_callbacks.php",
        r#"<?php
// requires: zip
$file = sys_get_temp_dir() . '/php-rs-commit-' . getmypid() . '.zip';
$zip = new ZipArchive;
$zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('a', 'previous');
$progress = [];
$cancel = 0;
// The final callback runs after the rename, even for a rate of 1.0.
$zip->registerProgressCallback(1.0, function ($rate) use (&$progress, $file) {
    $progress[] = [$rate, is_file($file)];
});
$zip->registerCancelCallback(function () use (&$cancel) {
    return ++$cancel === 3 ? 1 : 0;
});
var_dump($zip->close(), $progress, $cancel);

$before = file_get_contents($file);
$zip->open($file);
$zip->addFromString('b', 'new');
$zip->registerCancelCallback(function () { return 1; });
var_dump(@$zip->close(), $zip->status, $zip->getStatusString());
var_dump(file_get_contents($file) === $before);

$zip->open($file);
$zip->addFromString('c', 'new');
$zip->setEncryptionName('c', ZipArchive::EM_AES_256);
var_dump(@$zip->close(), $zip->status, $zip->getStatusString());
var_dump(file_get_contents($file) === $before);
unlink($file);
"#,
    )
    .check(
        r#"bool(true)
array(2) {
  [0]=>
  array(2) {
    [0]=>
    float(0)
    [1]=>
    bool(false)
  }
  [1]=>
  array(2) {
    [0]=>
    float(1)
    [1]=>
    bool(true)
  }
}
int(3)
bool(false)
int(32)
string(19) "Operation cancelled"
bool(true)
bool(false)
int(18)
string(16) "Invalid argument"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn metadata_transitions() {
    super::Case::new(
        "zip/metadata_transitions.php",
        r#"<?php
// requires: zip
$base = sys_get_temp_dir() . '/php-rs-zip-metadata-' . getmypid();
$file = "$base.zip";
$source = "$base.txt";
file_put_contents($source, 'new contents');
chmod($source, 0600);
$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$z->addFromString('a', 'original');
$z->setCommentIndex(0, 'comment');
$z->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100640 << 16);
$z->addEmptyDir('dir');
$z->close();

// Restoring the original metadata cancels the pending rewrite.
$before = file_get_contents($file);
$z->open($file);
$z->getExternalAttributesIndex(0, $os, $attr);
var_dump($z->renameIndex(0, 'a'), $z->renameIndex(0, 'dir/'), $z->status);
var_dump($z->renameIndex(0, 'b'), $z->renameIndex(0, 'a'));
var_dump($z->setCommentName('a', 'temporary'), $z->setCommentName('a', 'comment'));
var_dump($z->setExternalAttributesIndex(0, $os, 0100755 << 16));
var_dump($z->setExternalAttributesIndex(0, $os, $attr));
$called = false;
$z->registerProgressCallback(0, function ($p) use (&$called) { $called = true; });
var_dump($z->setArchiveFlag(ZipArchive::AFL_RDONLY, 1), $z->close(), $called);
var_dump(file_get_contents($file) === $before);

// A no-op attribute setter lets a later replacement take its source mode.
$z->open($file);
$z->setExternalAttributesIndex(0, $os, $attr);
var_dump($z->addFile($source, 'a'), $z->close());
$z->open($file, ZipArchive::RDONLY);
$z->getExternalAttributesIndex(0, $os, $attr);
var_dump(decoct($attr >> 16));
foreach ([0, 9] as $i) {
    var_dump($z->renameIndex($i, 'dir/'), $z->status);
    var_dump($z->setCompressionIndex($i, 999), $z->status);
    var_dump($z->setMtimeIndex($i, 1262304000), $z->status);
    var_dump($z->deleteIndex($i), $z->status);
}
$z->clearError();
// Clearing an unset flag is a no-op even on a read-only archive.
// The Linux reference does not name flag 8 (AFL_WANT_TORRENTZIP).
var_dump($z->setArchiveFlag(8, 0), $z->status);
foreach ([0, ZipArchive::FL_UNCHANGED, ZipArchive::FL_NOCASE, ZipArchive::FL_NODIR,
          ZipArchive::FL_ENC_RAW, ZipArchive::FL_ENC_STRICT] as $flag) {
    $z->statIndex(9);
    var_dump($z->locateName('a', $flag), $z->status);
}
$z->close();

// A codec setter may restore metadata by index without undoing deletion.
$z->open($file);
var_dump($z->deleteIndex(0), $z->renameIndex(0, 'dir/'), $z->status);
$z->clearError();
var_dump($z->setCompressionIndex(0, ZipArchive::CM_STORE), $z->getNameIndex(0));
var_dump($z->locateName('a'), $z->locateName('a', ZipArchive::FL_NOCASE));
var_dump($z->getFromIndex(0), $z->status, $z->getFromIndex(0, 0, ZipArchive::FL_UNCHANGED));
var_dump($z->close(), $z->open($file), $z->numFiles, $z->getNameIndex(0));
$z->addFromString('new', 'test');
$z->unchangeIndex(1);
var_dump($z->setEncryptionIndex(1, ZipArchive::EM_NONE), $z->getNameIndex(1));
var_dump($z->statIndex(1)['comp_method'] ?? false, $z->getFromIndex(1), $z->status);
var_dump(@$z->close(), $z->status);
unlink($source);
unlink($file);
"#,
    )
    .check(
        r#"bool(true)
bool(false)
int(18)
bool(true)
bool(true)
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
string(6) "100600"
bool(false)
int(25)
bool(false)
int(25)
bool(false)
int(25)
bool(false)
int(25)
bool(false)
int(18)
bool(false)
int(18)
bool(false)
int(18)
bool(false)
int(18)
bool(true)
int(0)
int(0)
int(18)
int(0)
int(18)
int(0)
int(0)
int(0)
int(0)
int(0)
int(0)
int(0)
int(0)
bool(true)
bool(false)
int(23)
bool(true)
string(1) "a"
bool(false)
int(0)
bool(false)
int(15)
string(12) "new contents"
bool(true)
bool(true)
int(1)
string(4) "dir/"
bool(true)
string(0) ""
int(65535)
bool(false)
int(20)
bool(false)
int(20)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn names() {
    super::Case::new(
        "zip/names.php",
        r#"<?php
// requires: zip
$path = sys_get_temp_dir() . '/php-rs-zip-names-' . getmypid() . '.zip';
$z = new ZipArchive;
$z->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
var_dump($z->addFromString('', 'empty'));
var_dump($z->addFromString("\x82.txt", 'cp437', ZipArchive::FL_ENC_CP437));
var_dump($z->addFromString("ü.txt", 'forced', ZipArchive::FL_ENC_CP437));
var_dump($z->addFromString("\x84", 'invalid', ZipArchive::FL_ENC_UTF_8));
var_dump($z->addFromString("a\0b", 'nul'));
var_dump($z->setArchiveComment("x\0y"));
var_dump($z->setCommentIndex(1, "x\0y"), $z->getCommentIndex(1));
foreach ([0, ZipArchive::FL_ENC_RAW, ZipArchive::FL_ENC_STRICT] as $flags) {
    var_dump(bin2hex($z->getNameIndex(2, $flags)));
}
var_dump($z->close(), $z->open($path));
for ($i = 0; $i < $z->numFiles; $i++) {
    foreach ([0, ZipArchive::FL_ENC_RAW, ZipArchive::FL_ENC_STRICT] as $flags) {
        var_dump(bin2hex($z->getNameIndex($i, $flags)));
    }
}
var_dump($z->getFromName("é.txt"), $z->close());
unlink($path);
"#,
    )
    .check(
        b"bool(true)\n\
bool(true)\n\
bool(true)\n\
bool(false)\n\
bool(true)\n\
bool(false)\n\
bool(true)\n\
string(3) \"x\x00y\"\n\
string(20) \"e2949ce2959d2e747874\"\n\
string(12) \"c3bc2e747874\"\n\
string(20) \"e2949ce2959d2e747874\"\n\
bool(true)\n\
bool(true)\n\
string(0) \"\"\n\
string(0) \"\"\n\
string(0) \"\"\n\
string(12) \"c3a92e747874\"\n\
string(10) \"822e747874\"\n\
string(12) \"c3a92e747874\"\n\
string(12) \"c3bc2e747874\"\n\
string(12) \"c3bc2e747874\"\n\
string(20) \"e2949ce2959d2e747874\"\n\
string(2) \"61\"\n\
string(2) \"61\"\n\
string(2) \"61\"\n\
string(5) \"cp437\"\n\
bool(true)\n",
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn pending_compression() {
    super::Case::new(
        "zip/pending_compression.php",
        r#"<?php
// requires: zip
$file = sys_get_temp_dir() . '/php-rs-zip-pending-' . getmypid() . '.zip';
$z = new ZipArchive;
$text = str_repeat("bytes\0", 2000);
foreach ([8, 12, 14, 93, 95] as $method) {
    if (!ZipArchive::isCompressionMethodSupported($method)) continue;
    $z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $z->addFromString('a', $text);
    $z->setCompressionIndex(0, $method);
    $z->close();

    $z->open($file);
    $packed = $z->getFromIndex(0, 0, ZipArchive::FL_COMPRESSED);
    $z->addFromString('a', $packed);
    // The default read is limited by the size reported for the new source.
    var_dump($z->getFromName('a') === substr($text, 0, strlen($packed)));
    var_dump($z->getFromIndex(0, 20000) === $text);
    $s = $z->getStreamName('a');
    if ($s === false) {
        var_dump($s, $z->status);
    } else {
        var_dump(stream_get_meta_data($s)['seekable'], stream_get_contents($s) === $text);
        fclose($s);
    }
    var_dump($z->getFromIndex(0, 0, ZipArchive::FL_UNCHANGED) === $text);
    var_dump($z->getFromIndex(0, 0, ZipArchive::FL_COMPRESSED), $z->status);
    $z->close();

    // Closing compresses the original input, even after a decoded read.
    $z->open($file);
    var_dump($z->getFromName('a') === $packed);
    $z->close();
}

$z->open($file);
set_error_handler(function ($code, $message) { echo $message, "\n"; });
foreach ([[8, "x"], [8, "not compressed"], [12, "!"], [14, "bad header"],
          [93, "abc"], [95, "short data"], [95, "not compressed"]] as [$method, $data]) {
    if (!ZipArchive::isCompressionMethodSupported($method)) continue;
    $z->addFromString('new', $data);
    $z->setCompressionName('new', $method);
    var_dump($z->getFromName('new'), $z->status);
    $s = $z->getStreamIndex(1);
    if ($s === false) {
        var_dump($s, $z->status);
    } else {
        var_dump(stream_get_meta_data($s)['seekable'], stream_get_contents($s));
        fclose($s);
    }
}
restore_error_handler();
$z->setCompressionIndex(1, ZipArchive::CM_STORE);
var_dump($z->getFromIndex(1));
$z->close();
unlink($file);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
int(15)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
int(15)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
int(15)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
int(15)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
int(15)
bool(true)
string(0) ""
int(0)
bool(false)
string(0) ""
ZipArchive::getFromName(): Cannot read entry: Zlib error: data error
bool(false)
int(0)
stream_get_contents(): Zip stream error: Zlib error: data error
bool(false)
string(0) ""
ZipArchive::getFromName(): Cannot read entry: Compressed data invalid
bool(false)
int(0)
stream_get_contents(): Zip stream error: Compressed data invalid
bool(false)
string(0) ""
ZipArchive::getFromName(): Cannot read entry: Compressed data invalid
bool(false)
int(0)
stream_get_contents(): Zip stream error: Compressed data invalid
bool(false)
string(0) ""
ZipArchive::getFromName(): Cannot read entry: Internal error
bool(false)
int(0)
stream_get_contents(): Zip stream error: Internal error
bool(false)
string(0) ""
string(0) ""
int(0)
bool(false)
string(0) ""
ZipArchive::getFromName(): Cannot read entry: Internal error
bool(false)
int(0)
stream_get_contents(): Zip stream error: Internal error
bool(false)
string(0) ""
string(14) "not compressed"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn pending_lzma() {
    super::Case::new(
        "zip/pending_lzma.php",
        r#"<?php
// requires: zip
if (!ZipArchive::isCompressionMethodSupported(14)) return;
$file = sys_get_temp_dir() . '/php-rs-zip-lzma-' . getmypid() . '.zip';
$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
// A fixed method-14 payload keeps prefix offsets independent of the encoder.
$packed = hex2bin('091405005d0000040000309c8868318cc3b836fd0af8336ce3713b9e7f23ffffcd070000');
$original = str_repeat('arbitrary', 100);
// New members have no end-marker flag and use the input length as the size.
$z->addFromString('a', hex2bin('091405005d000004000030c1fbffffffe0000000'));
$z->setCompressionIndex(0, 14);
var_dump(@$z->getFromIndex(0, 1), $z->status);
$z->addFromString('a', $packed);
var_dump($z->getFromIndex(0, 5), @$z->getFromIndex(0), $z->status);
$z->close();
$z->open($file);
// The saved entry has the LZMA end-marker flag. Its replacement can expand
// beyond the size returned by statIndex() before close.
for ($i = 0; $i <= strlen($packed); $i++) {
    $z->addFromString('a', substr($packed, 0, $i));
    $z->setCompressionIndex(0, 14);
    $prefix = $z->getFromIndex(0, 1024);
    $s = $z->getStreamName('a');
    $stream = stream_get_contents($s);
    fclose($s);
    var_dump(strlen($prefix), $stream === $prefix, $prefix === substr($original, 0, strlen($prefix)));
}
$z->close();
$z->open($file);
var_dump($z->getFromIndex(0) === $packed);
$z->close();
unlink($file);
"#,
    )
    .check(r#"bool(false)
int(0)
string(5) "arbit"
bool(false)
int(0)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(0)
bool(true)
bool(true)
int(1)
bool(true)
bool(true)
int(1)
bool(true)
bool(true)
int(2)
bool(true)
bool(true)
int(3)
bool(true)
bool(true)
int(4)
bool(true)
bool(true)
int(5)
bool(true)
bool(true)
int(6)
bool(true)
bool(true)
int(6)
bool(true)
bool(true)
int(8)
bool(true)
bool(true)
int(9)
bool(true)
bool(true)
int(9)
bool(true)
bool(true)
int(282)
bool(true)
bool(true)
int(282)
bool(true)
bool(true)
int(555)
bool(true)
bool(true)
int(555)
bool(true)
bool(true)
int(828)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
int(900)
bool(true)
bool(true)
bool(true)
"#.as_bytes(),0);
}

#[cfg(feature = "ext-zip")]
#[test]
fn replace_metadata() {
    super::Case::new(
        "zip/replace_metadata.php",
        r#"<?php
// requires: zip
// Existing directory metadata remains visible until the replacement is committed.
$base = sys_get_temp_dir() . '/php-rs-zip-replace-' . getmypid();
$file = "$base.zip";
$source = "$base.txt";
file_put_contents($source, str_repeat('b', 100));
chmod($source, 0600);
function describeEntry($zip) {
    $zip->getExternalAttributesIndex(0, $os, $attrs);
    $stat = $zip->statIndex(0);
    var_dump($os, decoct($attrs >> 16), $stat['comp_method'], $stat['comp_size'], $zip->getCommentIndex(0));
}
foreach (['string', 'file', 'explicit'] as $mode) {
    $zip = new ZipArchive;
    $zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $zip->addFromString('old', 'original');
    $zip->setCommentIndex(0, 'retained');
    $zip->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100751 << 16);
    $zip->setCompressionIndex(0, ZipArchive::CM_STORE);
    $zip->close();
    $zip->open($file);
    $zip->renameIndex(0, 'new');
    if ($mode === 'explicit') {
        $zip->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100700 << 16);
        $zip->setCompressionIndex(0, ZipArchive::CM_STORE);
    }
    if ($mode === 'string') {
        var_dump($zip->addFromString('new', str_repeat('b', 100)));
    } else {
        var_dump($zip->replaceFile($source, 0));
    }
    describeEntry($zip);
    var_dump($zip->close(), $zip->open($file));
    describeEntry($zip);
    var_dump($zip->getFromName('new') === file_get_contents($source));
    $zip->close();
}
unlink($source);
unlink($file);
"#,
    )
    .check(r#"bool(true)
int(3)
string(6) "100751"
int(0)
int(100)
string(8) "retained"
bool(true)
bool(true)
int(3)
string(6) "100751"
int(8)
int(6)
string(8) "retained"
bool(true)
bool(true)
int(3)
string(6) "100751"
int(0)
int(100)
string(8) "retained"
bool(true)
bool(true)
int(3)
string(6) "100600"
int(8)
int(6)
string(8) "retained"
bool(true)
bool(true)
int(3)
string(6) "100700"
int(0)
int(100)
string(8) "retained"
bool(true)
bool(true)
int(3)
string(6) "100700"
int(0)
int(100)
string(8) "retained"
bool(true)
"#.as_bytes(),0);
}

#[cfg(feature = "ext-zip")]
#[test]
fn replacement_encryption() {
    super::Case::new(
        "zip/replacement_encryption.php",
        r#"<?php
// requires: zip
$base = sys_get_temp_dir() . '/php-rs-zip-replacement-' . getmypid();
$file = "$base.zip";
$src = "$base.txt";
file_put_contents($src, 'replacement');
foreach ([ZipArchive::EM_TRAD_PKWARE, ZipArchive::EM_AES_256] as $method) {
    if (!ZipArchive::isEncryptionMethodSupported($method)) continue;
    $z = new ZipArchive;
    $z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    foreach (['string', 'file', 'index', 'before', 'after', 'kept'] as $name) {
        $z->addFromString($name, 'original');
        $z->setEncryptionName($name, $method, 'key');
    }
    $z->close();

    $z->open($file);
    $z->addFromString('string', 'replacement');
    $z->addFile($src, 'file');
    $z->replaceFile($src, 2);
    // Explicit encryption applies whether chosen before or after replacement.
    $z->setEncryptionName('before', $method, 'key');
    $z->addFromString('before', 'replacement');
    $z->addFromString('after', 'replacement');
    $z->setEncryptionName('after', $method, 'key');
    var_dump($z->close());

    $z = new ZipArchive;
    $z->open($file);
    for ($i = 0; $i < 6; $i++) {
        var_dump($z->statIndex($i)['encryption_method'], $z->getFromIndex($i));
    }
    $z->setPassword('key');
    foreach (['before', 'after', 'kept'] as $name) var_dump($z->getFromName($name));
    $z->addFromString('kept', 'another');
    var_dump($z->close());
    $z = new ZipArchive;
    $z->open($file);
    var_dump($z->statName('kept')['encryption_method'], $z->getFromName('kept'));
    $z->close();
}
unlink($file);
unlink($src);
"#,
    )
    .check(
        r#"bool(true)
int(0)
string(11) "replacement"
int(0)
string(11) "replacement"
int(0)
string(11) "replacement"
int(1)
bool(false)
int(1)
bool(false)
int(1)
bool(false)
string(11) "replacement"
string(11) "replacement"
string(8) "original"
bool(true)
int(0)
string(7) "another"
bool(true)
int(0)
string(11) "replacement"
int(0)
string(11) "replacement"
int(0)
string(11) "replacement"
int(259)
bool(false)
int(259)
bool(false)
int(259)
bool(false)
string(11) "replacement"
string(11) "replacement"
string(8) "original"
bool(true)
int(0)
string(7) "another"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn transaction() {
    super::Case::new(
        "zip/transaction.php",
        r#"<?php
// requires: zip
$base = sys_get_temp_dir() . '/php-rs-zip-transaction-' . getmypid();
$file = "$base.zip";
$source = "$base.txt";
$zip = new ZipArchive;
$zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('dir/a', 'original');
$zip->setCompressionIndex(0, ZipArchive::CM_STORE);
$zip->setCommentIndex(0, 'comment');
$zip->setArchiveComment('archive');
$zip->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100755 << 16);
$zip->addFromString('b', 'second');
var_dump($zip->close());
$before = file_get_contents($file);
file_put_contents($source, '0123456789');
$zip->open($file);
var_dump($zip->renameIndex(0, 'new'), $zip->deleteName('b'));
var_dump($zip->getNameIndex(0, ZipArchive::FL_UNCHANGED), $zip->numFiles);
var_dump($zip->locateName('new'), $zip->locateName('a', ZipArchive::FL_UNCHANGED | ZipArchive::FL_NODIR));
var_dump($zip->getFromIndex(1, 0, ZipArchive::FL_UNCHANGED));
var_dump($zip->replaceFile($source, 1), $zip->status === ZipArchive::ER_DELETED);
$zip->setArchiveComment('temporary');
var_dump($zip->unchangeAll(), $zip->comment, $zip->close());
var_dump(file_get_contents($file) === $before);
$zip->open($file);
var_dump($zip->addFile($source, 'slice', 2, 4, ZipArchive::FL_OPEN_FILE_NOW));
unlink($source);
var_dump($zip->getFromName('slice'), $zip->status === ZipArchive::ER_CHANGED);
var_dump($zip->close(), $zip->open($file));
var_dump($zip->getExternalAttributesName('dir/a', $os, $mode), $os, $mode);
var_dump($zip->getFromName('slice'), $zip->getCommentName('dir/a'));
$one = $zip->getStreamIndex(0);
$two = $zip->getStreamName('dir/a');
var_dump(fread($one, 2), fseek($two, -3, SEEK_END), stream_get_contents($two), stream_get_contents($one));
fclose($one);
fclose($two);
var_dump($zip->close());
unlink($file);
"#,
    )
    .check(r#"bool(true)
bool(true)
bool(true)
string(5) "dir/a"
int(2)
int(0)
int(0)
string(6) "second"
bool(false)
bool(true)
bool(true)
string(7) "archive"
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
int(3)
int(2179792896)
string(4) "2345"
string(7) "comment"
string(2) "or"
int(0)
string(3) "nal"
string(6) "iginal"
bool(true)
"#.as_bytes(),0);
}

#[cfg(feature = "ext-zip")]
#[test]
fn undo_new_entries() {
    super::Case::new(
        "zip/undo_new_entries.php",
        r#"<?php
// requires: zip
// An undone addition keeps its index, but has no source for a later rewrite.
$file = sys_get_temp_dir() . '/php-rs-zip-undo-' . getmypid() . '.zip';
foreach (['undo', 'delete-undo', 'delete', 'undo-all', 'undo-add', 'undo-comment'] as $action) {
    echo "$action\n";
    $z = new ZipArchive;
    $z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $z->addFromString('a', 'one');
    $z->addFromString('b', 'two');
    if ($action == 'delete' || $action == 'delete-undo') {
        var_dump($z->deleteIndex(0));
    }
    if ($action == 'undo') {
        var_dump($z->unchangeName('a'));
    } elseif ($action == 'delete-undo') {
        var_dump($z->unchangeIndex(0));
    } elseif ($action != 'delete') {
        var_dump($z->unchangeAll());
        if ($action == 'undo-add') {
            $z->addFromString('c', 'three');
        } elseif ($action == 'undo-comment') {
            $z->setArchiveComment('changed');
        }
    }
    var_dump($z->numFiles, $z->getNameIndex(0), $z->getNameIndex(1));
    var_dump($z->close(), $z->status, file_exists($file));
    @unlink($file);
}

$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE);
$z->addFromString('existing', 'original');
$z->close();
$before = file_get_contents($file);
foreach ([false, true] as $edit) {
    $z->open($file);
    $z->addFromString('new', 'data');
    $z->unchangeAll();
    if ($edit) {
        $z->addFromString('existing', 'replacement');
    }
    var_dump($z->close(), $z->status, file_get_contents($file) === $before);
}
unlink($file);
"#,
    )
    .with_script()
    .check(
        r#"undo
bool(true)
int(2)
bool(false)
string(1) "b"

Warning: ZipArchive::close(): Internal error in @SCRIPT@ on line 27
bool(false)
int(20)
bool(false)
delete-undo
bool(true)
bool(true)
int(2)
bool(false)
string(1) "b"

Warning: ZipArchive::close(): Internal error in @SCRIPT@ on line 27
bool(false)
int(20)
bool(false)
delete
bool(true)
int(2)
bool(false)
string(1) "b"
bool(true)
int(0)
bool(true)
undo-all
bool(true)
int(2)
bool(false)
bool(false)
bool(true)
int(0)
bool(false)
undo-add
bool(true)
int(3)
bool(false)
bool(false)

Warning: ZipArchive::close(): Internal error in @SCRIPT@ on line 27
bool(false)
int(20)
bool(false)
undo-comment
bool(true)
int(2)
bool(false)
bool(false)

Warning: ZipArchive::close(): Internal error in @SCRIPT@ on line 27
bool(false)
int(20)
bool(false)
bool(true)
int(0)
bool(true)

Warning: ZipArchive::close(): Internal error in @SCRIPT@ on line 43
bool(false)
int(20)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zip")]
#[test]
fn zstd_levels() {
    let expected: &[u8] = r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#
    .as_bytes();
    super::Case::new(
        "zip/zstd_levels.php",
        r#"<?php
// requires: zip
// Older reference headers do not name ZIP compression method 93.
$method = defined('ZipArchive::CM_ZSTD') ? ZipArchive::CM_ZSTD : 93;
$file = sys_get_temp_dir() . '/php-rs-zstd-' . getmypid() . '.zip';
$zip = new ZipArchive;
$zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$data = '';
for ($i = 0; $i < 4000; ++$i) {
    $data .= pack('V', $i % 557) . str_repeat(chr($i % 31), $i % 64);
}
$levels = [0, 1, 3, 10, 23];
foreach ($levels as $level) {
    $zip->addFromString("entry$level", $data);
    $zip->setCompressionName("entry$level", $method, $level);
}
var_dump($zip->close(), $zip->open($file));
foreach ($levels as $level) {
    $name = "entry$level";
    $frames[$level] = $zip->getFromName($name, 0, ZipArchive::FL_COMPRESSED);
    var_dump($zip->getFromName($name) === $data);
}
var_dump($frames[0] === $frames[3], $frames[23] === $frames[3], $frames[1] !== $frames[10]);
$zip->close();
unlink($file);
"#,
    )
    .check(expected, 0);
}
