<?php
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
