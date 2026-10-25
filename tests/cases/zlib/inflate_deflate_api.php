<?php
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
