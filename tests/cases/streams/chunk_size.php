<?php
// stream_set_chunk_size / stream_supports_lock / stream_isatty / fputs
// (streamsfuncs.c:1424, 1589, 1601; basic_functions_arginfo.h fputs alias)
$f = fopen('php://memory', 'r+');
var_dump(stream_set_chunk_size($f, 100));
var_dump(stream_set_chunk_size($f, 8192));
try {
    stream_set_chunk_size($f, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    stream_set_chunk_size($f, -1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
// memory/temp ops answer NOTIMPL for LOCKING; the plain-files ops answer OK
var_dump(stream_supports_lock($f));
$t = tmpfile();
var_dump(stream_supports_lock($t));
var_dump(stream_isatty($f));
var_dump(stream_isatty(STDOUT));
// fputs is the fwrite fentry
$m = fopen('php://memory', 'r+');
var_dump(fputs($m, 'xy'));
var_dump(fputs($m, 'z', 1));
rewind($m);
var_dump(fread($m, 10));
fclose($m);
fclose($f);
fclose($t);
