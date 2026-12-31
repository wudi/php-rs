#[cfg(feature = "ext-bz2")]
#[test]
fn basics() {
    super::Case::new("bz2/basics.php", r#"<?php
// requires: bz2

// ---- bzopen: bad modes
var_dump(@bzopen('/tmp/nonexistent-bz2-test.bz2', 'x'));
var_dump(@bzopen('', 'r'));
var_dump(@bzopen("/tmp/no\0such", 'r'));

// ---- bzopen on a nonexistent file warns and returns false
$fp = bzopen('/tmp/nonexistent-bz2-test.bz2', 'r');
var_dump($fp);

// ---- round trip through a real file
$f = 'php-bz2-roundtrip.bz2';
$fp = bzopen($f, 'w');
var_dump(bzwrite($fp, "hello world\n", 5));
var_dump(bzflush($fp));
bzclose($fp);

$fp = bzopen($f, 'r');
var_dump(bzread($fp, 5));
var_dump(bzread($fp, 100));
var_dump(feof($fp));
bzclose($fp);
bzclose($fp);

// ---- bzcompress / bzdecompress
$c = bzcompress("some data to compress", 4, 0);
var_dump(is_string($c));
var_dump(bzdecompress($c));
var_dump(bzdecompress("not bzip2 data"));

// ---- error functions before/after a failed read
$bad = bzopen(__DIR__ . '/not-here.bz2', 'r');
var_dump($bad);

echo "Done\n";
"#)
        .with_script()
        .check(r#"
Fatal error: Uncaught ValueError: bzopen(): Argument #2 ($mode) must be either "r" or "w" in @SCRIPT@:5
Stack trace:
#0 @SCRIPT@(5): bzopen('/tmp/nonexisten...', 'x')
#1 {main}
  thrown in @SCRIPT@ on line 5
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-bz2")]
#[test]
fn errors() {
    super::Case::new(
        "bz2/errors.php",
        r#"<?php
// requires: bz2

// ---- bzopen on a stream resource (inner-stream lifetime)
$file = 'php-bz2-resource.bz2';
file_put_contents($file, bzcompress('inner resource payload'));

$raw = fopen($file, 'r');
$bz = bzopen($raw, 'r');
var_dump(get_resource_type($bz));
var_dump(bzread($bz, 64));
// the raw handle is unusable through bz error functions
bzclose($bz);
// after bzclose the inner stream is freed too
try {
    var_dump(fread($raw, 4));
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// ---- bzopen on a write-mode inner stream is rejected
$w = fopen('php://memory', 'w+b');
var_dump(@bzopen($w, 'r'));
fclose($w);

// ---- bzerrno/bzerrstr/bzerror on a fresh handle and after EOF
$fp = bzopen($file, 'r');
var_dump(bzerrno($fp));
var_dump(bzerrstr($fp));
var_dump(bzerror($fp));
bzread($fp, 1024);
var_dump(bzerrno($fp));
var_dump(bzerrstr($fp));
bzclose($fp);

// ---- errors on non-bz streams
$plain = fopen('php-bz2-plain.txt', 'w');
try {
    bzerrno($plain);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
fclose($plain);
try {
    bzerrno($plain);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// ---- bzwrite on a read handle
$fp = bzopen($file, 'r');
var_dump(bzwrite($fp, 'nope'));
var_dump(bzerror($fp));
bzclose($fp);

echo "Done\n";
"#,
    )
    .check(
        r#"string(6) "stream"
string(22) "inner resource payload"
TypeError: fread(): Argument #1 ($stream) must be an open stream resource
bool(false)
int(0)
string(2) "OK"
array(2) {
  ["errno"]=>
  int(0)
  ["errstr"]=>
  string(2) "OK"
}
int(0)
string(2) "OK"
bzerrno(): Argument #1 ($bz) must be a bz2 stream
bzerrno(): Argument #1 ($bz) must be an open stream resource
bool(false)
array(2) {
  ["errno"]=>
  int(-1)
  ["errstr"]=>
  string(14) "SEQUENCE_ERROR"
}
Done
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-bz2")]
#[test]
fn filters() {
    super::Case::new(
        "bz2/filters.php",
        r#"<?php
// requires: bz2

// ---- stream filters on file streams
$text = 'I am the very model of a modern major general.';
$f = 'php-bz2-filter-out.bz2';
$fp = fopen($f, 'w');
stream_filter_append($fp, 'bzip2.compress', STREAM_FILTER_WRITE);
fwrite($fp, $text);
fclose($fp);

$fp = fopen($f, 'r');
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ);
var_dump(fread($fp, 100));
fclose($fp);

// ---- filter chain with base64 (close-time flush must reach both filters)
$fp = fopen('php://memory', 'w+b');
stream_filter_append($fp, 'bzip2.compress', STREAM_FILTER_WRITE);
stream_filter_append($fp, 'convert.base64-encode', STREAM_FILTER_WRITE);
fwrite($fp, 'hello');
rewind($fp);
$enc = stream_get_contents($fp);
fclose($fp);
var_dump($enc);

$fp = fopen('php://memory', 'w+b');
fwrite($fp, $enc);
rewind($fp);
stream_filter_append($fp, 'convert.base64-decode', STREAM_FILTER_READ);
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ);
var_dump(stream_get_contents($fp));
fclose($fp);

// ---- concatenated streams
$two = bzcompress('first-') . bzcompress('-second');
file_put_contents('php-bz2-concat.bz2', $two);
$fp = fopen('php-bz2-concat.bz2', 'r');
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ, ['concatenated' => true]);
var_dump(stream_get_contents($fp));
fclose($fp);

// ---- decompress of broken data notices and fails
file_put_contents('php-bz2-broken.bz2', 'this is not bzip2 data at all');
$fp = fopen('php-bz2-broken.bz2', 'r');
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ);
var_dump(fread($fp, 64));
fclose($fp);

// ---- filter params validation
$fp = fopen('php://memory', 'w+b');
var_dump(@stream_filter_append($fp, 'bzip2.compress', STREAM_FILTER_WRITE, ['blocks' => 99]));
fclose($fp);

echo "Done\n";
"#,
    )
    .check(
        r#"string(46) "I am the very model of a modern major general."
string(36) "QlpoNDFBWSZTWRkxZT0AAACBAAJEoAAhmmgz"
string(0) ""
string(13) "first--second"

Notice: fread(): bzip2 decompression failed in Standard input code on line 47
bool(false)
resource(22) of type (stream filter)
Done
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-bz2")]
#[test]
fn wrapper() {
    super::Case::new("bz2/wrapper.php", r#"<?php
// requires: bz2

// ---- compress.bzip2:// wrapper read
$c = bzcompress("wrapper payload line\n");
file_put_contents('php-bz2-wrapper.bz2', $c);

$fp = fopen('compress.bzip2://php-bz2-wrapper.bz2', 'r');
var_dump(stream_get_contents($fp));
fclose($fp);

$fp = fopen('php-bz2-wrapper.bz2', 'rb');
var_dump(stream_get_meta_data($fp)['wrapper_type']);
var_dump(stream_get_meta_data($fp)['stream_type']);
fclose($fp);

// ---- wrapper write
$fp = fopen('compress.bzip2://php-bz2-wrapw.bz2', 'w');
var_dump(fwrite($fp, "written through the wrapper\n"));
fclose($fp);
$fp = fopen('php-bz2-wrapw.bz2', 'r');
var_dump(bzread($fp, 64));
fclose($fp);

// ---- wrapper errors
$fp = @fopen('compress.bzip2:///tmp/nonexistent-bz2-wrapper.bz2', 'r');
var_dump($fp);

// ---- stream functions on a bz2 handle
$fp = bzopen('php-bz2-wrapper.bz2', 'r');
var_dump(get_resource_type($fp));
var_dump(fread($fp, 8));
var_dump(fseek($fp, 0));
var_dump(fread($fp, 8));
var_dump(stream_get_meta_data($fp)['seekable']);
fclose($fp);
var_dump(get_resource_type($fp));

echo "Done\n";
"#)
        .check(b"string(21) \"wrapper payload line\n\"\nstring(9) \"plainfile\"\nstring(5) \"STDIO\"\nint(28)\nstring(62) \"BZh91AY&SYvA\x1f\x9b\0\0\r\xd1\x80\0\x10@\0\"\xe1\xd6\x80 \x001\0\0\x08\x87\xa3SM\xa2Q\x92\x02WA\xa0\xee(cIMy\xcc\xf8\xbb\x92)\xc2\x84\x83\xb2\x08\xfc\xd8\"\nbool(false)\nstring(6) \"stream\"\nstring(8) \"wrapper \"\n\nWarning: fseek(): Stream does not support seeking in Standard input code on line 33\nint(-1)\nstring(8) \"payload \"\nbool(false)\nstring(7) \"Unknown\"\nDone\n", 0);
}
