#[cfg(feature = "ext-zlib")]
#[test]
fn encode_decode() {
    super::assert_php(
        r#"<?php
// requires: zlib
// zlib.c php_zlib_encode / php_zlib_decode: every encoding and level, the
// zero-terminated input, the ANY-encoding raw retry.
$data = str_repeat("The quick brown fox jumps over the lazy dog. 0123456789\n", 20);
foreach ([ZLIB_ENCODING_RAW, ZLIB_ENCODING_GZIP, ZLIB_ENCODING_DEFLATE] as $enc) {
    foreach ([0, 1, 6, 9, -1] as $level) {
        $c = gzdeflate($data, $level, $enc);
        var_dump(strlen($c) > 0, gzinflate($c, 0, $enc) === $data);
    }
}
var_dump(gzcompress($data) === gzdeflate($data, -1, ZLIB_ENCODING_DEFLATE));
var_dump(gzuncompress(gzcompress($data)) === $data);
var_dump(gzencode($data) === gzdeflate($data, -1, ZLIB_ENCODING_GZIP));
var_dump(gzdecode(gzencode($data)) === $data);
var_dump(bin2hex(gzencode("abc", 9)));
var_dump(bin2hex(gzdeflate("abc", 9)));
var_dump(bin2hex(gzcompress("abc", 9)));
var_dump(strlen(gzencode("", 6)), strlen(gzdeflate("", 6)));
// bad data: the warning text and the raw retry of the ANY encoding
var_dump(gzinflate("not compressed"));
var_dump(gzuncompress("not compressed"));
var_dump(gzdecode("not compressed"));
var_dump(gzuncompress(gzdeflate($data)));
var_dump(gzinflate(gzcompress($data)));
// max_length cuts the output short
var_dump(strlen(gzinflate(gzdeflate($data), 10)));
var_dump(gzinflate(gzdeflate($data), 10, ZLIB_ENCODING_RAW));
"#,
        r#"
Fatal error: Uncaught ArgumentCountError: gzinflate() expects at most 2 arguments, 3 given in /case.php:9
Stack trace:
#0 /case.php(9): gzinflate('\x01`\x04\x9F\xFBThe quick ...', 0, -15)
#1 {main}
  thrown in /case.php on line 9
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-zlib")]
#[test]
fn inflate_deflate_api() {
    super::assert_php(
        r#"<?php
// requires: zlib
// inflate_init/inflate_add/deflate_init/deflate_add and the two context
// classes, including the error paths.
$data = str_repeat("incremental zlib stream\n", 500);
$ctx = deflate_init(ZLIB_ENCODING_GZIP, ["level" => 9]);
var_dump($ctx instanceof DeflateContext);
$out = "";
foreach (str_split($data, 1000) as $chunk) {
    $out .= deflate_add($ctx, $chunk, ZLIB_NO_FLUSH);
}
$out .= deflate_add($ctx, "", ZLIB_FINISH);
var_dump(strlen($out) > 0, strlen($out) < strlen($data));
var_dump(gzdecode($out) === $data);
// a sync flush produces a usable prefix
$ctx = deflate_init(ZLIB_ENCODING_DEFLATE);
$p1 = deflate_add($ctx, substr($data, 0, 100), ZLIB_SYNC_FLUSH);
var_dump(strlen($p1) > 0);
// inflate_add with the end of the stream flips the status
$ctx = inflate_init(ZLIB_ENCODING_GZIP);
$back = inflate_add($ctx, $out, ZLIB_SYNC_FLUSH);
var_dump($back === $data);
var_dump(inflate_get_status($ctx));
var_dump(inflate_get_read_len($ctx));
// a dictionary (raw streams only)
$dict = "common prefix words here";
$ctx = deflate_init(ZLIB_ENCODING_RAW, ["dictionary" => $dict]);
$c = deflate_add($ctx, $data, ZLIB_FINISH);
$ctx = inflate_init(ZLIB_ENCODING_RAW, ["dictionary" => $dict]);
var_dump(inflate_add($ctx, $c, ZLIB_FINISH) === $data);
// bad parameters
var_dump(inflate_init(12345));
var_dump(deflate_init(12345));
var_dump(inflate_add(inflate_init(ZLIB_ENCODING_GZIP), "not gzip", ZLIB_FINISH));
// the contexts cannot be created directly or cloned
try { new InflateContext(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { new DeflateContext(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
$ctx = inflate_init(ZLIB_ENCODING_GZIP);
try { $c2 = clone $ctx; } catch (Error $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(1)
int(90)
bool(true)

Fatal error: Uncaught ValueError: Encoding mode must be ZLIB_ENCODING_RAW, ZLIB_ENCODING_GZIP or ZLIB_ENCODING_DEFLATE in /case.php:32
Stack trace:
#0 /case.php(32): inflate_init(12345)
#1 {main}
  thrown in /case.php on line 32
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-zlib")]
#[test]
fn output_handler() {
    super::assert_php(
        r#"<?php
// requires: zlib
// ob_gzhandler on the command line: no Accept-Encoding header arrives, so
// the handler declines (zlib.c php_zlib_output_encoding) and the buffer
// passes through unchanged.
var_dump(ob_gzhandler("x", PHP_OUTPUT_HANDLER_START));
var_dump(ob_start("ob_gzhandler"));
var_dump(ob_start("ob_gzhandler"));
echo "hi\n";
var_dump(zlib_get_coding_type());
var_dump(ob_get_clean());
var_dump(zlib_get_coding_type());
// zlib.output_compression switches the buffer on, but CLI still has no
// Accept-Encoding, so nothing is encoded
ini_set("zlib.output_compression", "1");
var_dump(ini_get("zlib.output_compression"));
var_dump(zlib_get_coding_type());
// Modifying the script's copy of $_SERVER cannot negotiate compression.
$_SERVER["HTTP_ACCEPT_ENCODING"] = "gzip";
var_dump(ob_gzhandler("x", PHP_OUTPUT_HANDLER_START | PHP_OUTPUT_HANDLER_FINAL));
var_dump(zlib_get_coding_type());
"#,
        r#"bool(false)
string(202) "bool(true)

Warning: ob_start(): Output handler 'ob_gzhandler' cannot be used twice in /case.php on line 8

Notice: ob_start(): Failed to create buffer in /case.php on line 8
bool(false)
hi
bool(false)
"
bool(false)

Warning: ini_set(): Cannot change zlib.output_compression - headers already sent in /case.php on line 15
string(1) "0"
bool(false)
bool(false)
bool(false)
"#.as_bytes(),
        0,
    );
}
