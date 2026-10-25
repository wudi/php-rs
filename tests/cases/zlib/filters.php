<?php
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
