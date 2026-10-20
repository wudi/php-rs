<?php
$p = __DIR__ . "/basic_tmp.txt";
$f = fopen($p, "w+");
var_dump(fwrite($f, "hello\nworld\0!"));
var_dump(ftell($f));
var_dump(rewind($f));
var_dump(fread($f, 6));
var_dump(fgets($f));
var_dump(feof($f));
var_dump(fgets($f));
var_dump(feof($f));
var_dump(fread($f, 4));
var_dump(fseek($f, 0));
var_dump(feof($f));
var_dump(fgetc($f), fgetc($f));
var_dump(fgets($f, 3));
var_dump(fwrite($f, "AB", 1));
rewind($f);
var_dump(fread($f, 100));
var_dump(fclose($f));
var_dump(get_resource_type($f), is_resource($f), get_debug_type($f));
try { fread($f, 5); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(fopen(__DIR__ . "/no_such_stream_file", "r"));
