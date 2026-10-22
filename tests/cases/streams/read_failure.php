<?php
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
