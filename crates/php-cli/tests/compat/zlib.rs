#[cfg(feature = "ext-zlib")]
#[test]
fn filters() {
    super::Case::new("zlib/filters.php", r#"<?php
// requires: zlib
// zlib_filter.c: the zlib.* filters, their parameter warnings and the
// zlib: notice when the data does not decode.
$data = str_repeat("filter me please\n", 100);
$p = __DIR__ . "/filters_tmp.bin";
$fp = fopen($p, "w+");
stream_filter_append($fp, "zlib.deflate", STREAM_FILTER_WRITE, ["level" => 9]);
fwrite($fp, $data);
fclose($fp);
var_dump(strlen(file_get_contents($p)) < strlen($data));
$fp = fopen($p, "r");
stream_filter_append($fp, "zlib.inflate", STREAM_FILTER_READ);
var_dump(stream_get_contents($fp) === $data);
fclose($fp);
// a filter parameter out of range warns and is ignored
$fp = fopen($p, "w");
stream_filter_append($fp, "zlib.deflate", STREAM_FILTER_WRITE, ["memory" => 99]);
stream_filter_append($fp, "zlib.deflate", STREAM_FILTER_WRITE, ["window" => 99]);
stream_filter_append($fp, "zlib.deflate", STREAM_FILTER_WRITE, ["level" => 99]);
fclose($fp);
// undecodable input: the filter reports "zlib: data error" through the
// function that runs the read
file_put_contents($p, "this is not deflate data at all");
$fp = fopen($p, "r");
stream_filter_append($fp, "zlib.inflate", STREAM_FILTER_READ);
var_dump(fread($fp, 100));
var_dump(fread($fp, 100));
fclose($fp);
// zlib.deflate over php://memory and the base64 chain
$fp = fopen("php://memory", "w+");
stream_filter_append($fp, "zlib.deflate", STREAM_FILTER_WRITE, ["window" => -15]);
stream_filter_append($fp, "convert.base64-encode", STREAM_FILTER_WRITE);
fwrite($fp, "hello");
rewind($fp);
var_dump(stream_get_contents($fp));
fclose($fp);
unlink($p);
"#)
        .with_script()
        .check(r#"bool(true)
bool(true)

Warning: stream_filter_append(): Invalid parameter given for memory level (99) in @SCRIPT@ on line 18

Warning: stream_filter_append(): Invalid parameter given for window size (99) in @SCRIPT@ on line 19

Warning: stream_filter_append(): Invalid compression level specified. (99) in @SCRIPT@ on line 20

Notice: fread(): zlib: data error in @SCRIPT@ on line 27
bool(false)
string(0) ""
string(12) "ykjNyckHAAAA"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-zlib")]
#[test]
fn gz_handles() {
    super::Case::new(
        "zlib/gz_handles.php",
        r#"<?php
// requires: zlib
// gzopen/gzread/gzwrite/gzseek and friends over the php_stream_gzio_ops.
$p = tempnam(sys_get_temp_dir(), "zlib-case-");
$data = str_repeat("line one\nline two\nline three\n", 100);
$h = gzopen($p, "w");
var_dump(gzwrite($h, $data));
var_dump(gzputs($h, "tail\n"));
var_dump(gztell($h));
var_dump(gzclose($h));
var_dump(strlen(file_get_contents($p)) > 0);
$h = gzopen($p, "r");
var_dump(gzgets($h));
var_dump(gzgetc($h));
var_dump(gztell($h));
var_dump(gzseek($h, 0));
var_dump(gzeof($h));
var_dump(strlen(gzread($h, 9)));
var_dump(gzrewind($h));
var_dump(substr(gzread($h, 8), 0, 4));
var_dump(gzpassthru($h) > 0);
var_dump(gzeof($h));
// a read-only handle takes no writes and reports 0
var_dump(gzwrite($h, "ignored"));
var_dump(gzclose($h));
// gzfile / readgzfile
var_dump(count(gzfile($p)));
ob_start();
var_dump(readgzfile($p));
$n = ob_get_clean();
var_dump((int) $n > 0);
// the meta array: the handle has no uri and its own stream_type
$h = gzopen($p, "r");
$m = stream_get_meta_data($h);
var_dump($m["stream_type"], $m["wrapper_type"], $m["mode"], isset($m["uri"]));
gzclose($h);
unlink($p);
"#,
    )
    .check(
        r#"int(2900)
int(5)
int(2905)
bool(true)
bool(true)
string(9) "line one
"
string(1) "l"
int(10)
int(0)
bool(false)
int(9)
bool(true)
string(4) "line"

line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
line one
line two
line three
tail
bool(true)
bool(true)
int(0)
bool(true)
int(301)
bool(false)

Warning: Undefined array key "wrapper_type" in Standard input code on line 35
string(4) "ZLIB"
NULL
string(1) "r"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zlib")]
#[test]
fn gzip_reader_members() {
    super::Case::new(
        "zlib/gzip_reader_members.php",
        r#"<?php
// requires: zlib
$path = tempnam(sys_get_temp_dir(), "gzip-reader-");
try {
    $first = str_repeat("first\n", 4000);
    $second = str_repeat("second\0", 4000);
    $packed = gzencode($second);
    file_put_contents($path, gzencode($first) . $packed . "trailing bytes");
    $stream = gzopen($path, "rb");
    var_dump(gzseek($stream, strlen($first) - 2));
    var_dump(bin2hex(gzread($stream, 10)), gztell($stream), gzeof($stream));
    var_dump(gzseek($stream, 0), gzread($stream, 6));
    gzclose($stream);
    var_dump(file_get_contents("compress.zlib://$path") === $first . $second);

    $crc = strlen($packed) - 8;
    $packed[$crc] = chr(ord($packed[$crc]) ^ 1);
    file_put_contents($path, $packed);
    $stream = gzopen($path, "rb");
    var_dump(strlen(gzread($stream, 10)), gzread($stream, 32768));
    var_dump(gztell($stream), gzeof($stream), gzseek($stream, 0));
    gzclose($stream);
} finally {
    unlink($path);
}
"#,
    )
    .check(
        r#"int(0)
string(20) "740a7365636f6e640073"
int(24008)
bool(false)
int(0)
string(6) "first
"
bool(true)
int(10)
bool(false)
int(10)
bool(false)
int(-1)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-zlib")]
#[test]
fn wrapper() {
    super::Case::new("zlib/wrapper.php", r#"<?php
// requires: zlib
// zlib_fopen_wrapper.c: the compress.zlib:// wrapper, its context level
// option, the "+" rejection and the meta array.
$p = __DIR__ . "/wrapper_tmp.gz";
$data = str_repeat("the quick brown fox jumps over the lazy dog 0123456789\n", 200);
function write_at(int $level, string $p, string $data) {
    $ctx = stream_context_create(["zlib" => ["level" => $level]]);
    $fp = fopen("compress.zlib://$p", "w", false, $ctx);
    for ($i = 0; $i < 10; ++$i) {
        fwrite($fp, $data);
    }
    fclose($fp);
    $s = filesize($p);
    unlink($p);
    return $s;
}
$s1 = write_at(1, $p, $data);
$s9 = write_at(9, $p, $data);
$s0 = write_at(0, $p, $data);
var_dump($s9 < $s1, $s0 > $s1);
// a written handle is flushed with Z_SYNC_FLUSH on close, so the file is
// complete before it is read back
$ctx = stream_context_create(["zlib" => ["level" => 9]]);
$fp = fopen("zlib://$p", "w", false, $ctx);
fwrite($fp, $data);
fclose($fp);
var_dump(strlen(file_get_contents($p)));
$fp = fopen("compress.zlib://$p", "r");
var_dump(strlen(stream_get_contents($fp)));
$m = stream_get_meta_data($fp);
var_dump($m["stream_type"], $m["wrapper_type"]);
fclose($fp);
// reading and writing at the same time is rejected
var_dump(fopen("compress.zlib://$p", "r+"));
var_dump(file_get_contents("compress.zlib://$p") === $data);
unlink($p);
"#)
        .with_script()
        .check(r#"bool(true)
bool(true)

Warning: fopen(): Unable to find the wrapper "zlib" - did you forget to enable it when you configured PHP? in @SCRIPT@ on line 25

Warning: fopen(zlib://@ROOT@/tests/cases/zlib/wrapper_tmp.gz): Failed to open stream: No such file or directory in @SCRIPT@ on line 25

Fatal error: Uncaught TypeError: fwrite(): Argument #1 ($stream) must be of type resource, false given in @SCRIPT@:26
Stack trace:
#0 @SCRIPT@(26): fwrite(false, 'the quick brown...')
#1 {main}
  thrown in @SCRIPT@ on line 26
"#.as_bytes(), 255);
}
