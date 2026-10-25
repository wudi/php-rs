<?php
// copy() is stream to stream (file.c:1407 php_copy_file_ctx), so a data://
// source works; the same file is not copied onto itself, and an unknown
// wrapper warns from the locate call before the stat.
$fn = tempnam(sys_get_temp_dir(), 'cp');
$data = 'data://plain/text;base64,' . base64_encode('hello');
var_dump(copy($data, $fn));
var_dump(file_get_contents($fn));

var_dump(copy($fn, $fn));
var_dump(copy($fn, sys_get_temp_dir()));
var_dump(copy('nope://x', $fn));
var_dump(file_get_contents($fn));
unlink($fn);
