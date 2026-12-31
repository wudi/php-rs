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

#[cfg(feature = "ext-zlib")]
#[test]
fn codec_boundaries() {
    // The gzip header includes the platform OS byte. Raw streams and
    // the transparent file mode below have identical bytes on both hosts.
    let [fixed, filtered, huffman, rle, stored, file] = if cfg!(target_os = "linux") {
        [
            "bb32f7e6b6ab1308a25192437a6f3907",
            "0f28a2fc1dc84ceededb5eff9d8e5336",
            "4ac26e2215002c7efaf9e10f3e5d32a3",
            "9ab88d7f2b83e505ab29a81034056af8",
            "db9ee483766258ed0645eb87f34f038d",
            "cbbc0ecc3d271c4fe95ddce641bda4fe",
        ]
    } else {
        [
            "c5c481dafaa90816b370736b6043c129",
            "29c84c6c818d5387bb2018ffac45f1c4",
            "89e152973f269bb3f7199a3f50baa6e3",
            "8c175ce79e69787033098cddfdc17dcf",
            "2b8189185a50b695e2f816e6d6c5bee5",
            "0cc1bd30d87f22517ef3d374c1e27f8c",
        ]
    };
    super::Case::new(
        "zlib/codec_boundaries.php",
        r#"<?php
// requires: zlib
// Framing, block selection, dictionary accounting and context reset.
$dict = "prefix\0words";
$options = ["dictionary" => $dict, "memory" => 1, "window" => 9];
$def = deflate_init(ZLIB_ENCODING_DEFLATE, $options);
$data = str_repeat($dict . "\xff", 30);
$packed = deflate_add($def, $data, ZLIB_FINISH);
echo bin2hex($packed), "\n";
foreach ([0, 1, 2, 5, 6] as $split) {
    $inf = inflate_init(ZLIB_ENCODING_DEFLATE, $options);
    $a = inflate_add($inf, substr($packed, 0, $split));
    $b = inflate_add($inf, substr($packed, $split), ZLIB_FINISH);
    var_dump($a . $b === $data, inflate_get_read_len($inf), inflate_get_status($inf));
}
var_dump(gzuncompress(deflate_add($def, $data, ZLIB_FINISH)) === $data);

$bytes = str_repeat("\0", 125);
for ($i = 0; $i < 5200; ++$i) {
    $bytes .= md5((string) $i, true);
}
foreach ([ZLIB_FIXED, ZLIB_FILTERED, ZLIB_HUFFMAN_ONLY, ZLIB_RLE] as $strategy) {
    $def = deflate_init(ZLIB_ENCODING_GZIP, ["strategy" => $strategy]);
    $packed = deflate_add($def, $bytes, ZLIB_SYNC_FLUSH) . deflate_add($def, "", ZLIB_FINISH);
    var_dump(md5($packed), gzdecode($packed) === $bytes);
}
$def = deflate_init(ZLIB_ENCODING_RAW, ["level" => 0]);
$packed = deflate_add($def, substr($bytes, 0, 70000), ZLIB_NO_FLUSH);
$packed .= deflate_add($def, "12345", ZLIB_SYNC_FLUSH);
$packed .= deflate_add($def, "", ZLIB_FINISH);
var_dump(md5($packed), strlen(gzinflate($packed)));

$stream = fopen("php://memory", "w+");
$filter = stream_filter_append($stream, "zlib.deflate", STREAM_FILTER_WRITE, ["level" => 0, "memory" => 1]);
fwrite($stream, $bytes);
stream_filter_remove($filter);
rewind($stream);
$packed = stream_get_contents($stream);
var_dump(md5($packed), gzinflate($packed) === $bytes);
fclose($stream);

$path = tempnam(sys_get_temp_dir(), "gzip-");
try {
    foreach (["w0", "wF", "wT"] as $mode) {
        $stream = gzopen($path, $mode);
        gzwrite($stream, "abc");
        gzseek($stream, 125);
        gzwrite($stream, substr($bytes, 125));
        fflush($stream);
        gzwrite($stream, "end");
        gzclose($stream);
        var_dump(md5_file($path), strlen(file_get_contents("compress.zlib://$path")));
    }
    $context = stream_context_create(["zlib" => ["level" => 11]]);
    $stream = fopen("compress.zlib://$path", "w", false, $context);
    var_dump(fwrite($stream, "abc"), fflush($stream), fclose($stream), file_get_contents($path));
} finally {
    unlink($path);
}
"#,
    )
    .check(format!(r#"18b41eea04be2b4062ff1fe50c100700ff14ac09
bool(true)
int(14)
int(1)
bool(true)
int(15)
int(1)
bool(true)
int(16)
int(1)
bool(true)
int(19)
int(1)
bool(true)
int(14)
int(1)
bool(true)
string(32) "{fixed}"
bool(true)
string(32) "{filtered}"
bool(true)
string(32) "{huffman}"
bool(true)
string(32) "{rle}"
bool(true)
string(32) "3a4f612ef6137adda47428dcfeabfad6"
int(70005)
string(32) "a19bde8ce16663b6cd5387512a52afb2"
bool(true)
string(32) "{stored}"
int(83328)
string(32) "{file}"
int(83328)
string(32) "7c79894e5b1db6522b0ce19de51840ae"
int(83328)
int(0)
bool(false)
bool(true)
string(0) ""
"#).as_bytes(), 0);
}
