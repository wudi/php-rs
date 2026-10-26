<?php
// plain_wrapper.c: O_APPEND writes land at EOF while stream->position (ftell)
// stays where it was, and fopen's "a+" keeps the fd out of append mode when
// Rust's OpenOptions would have seeked before every write.
$file = sys_get_temp_dir() . '/php_rs_append_' . getmypid() . '.txt';
file_put_contents($file, '0123456789');
$fp = fopen($file, 'a+');
var_dump(ftell($fp));
var_dump(fwrite($fp, 'AB'));
var_dump(ftell($fp));
var_dump(fread($fp, 100));
ftruncate($fp, 0);
var_dump(ftell($fp));
var_dump(fwrite($fp, 'XY'));
var_dump(ftell($fp));
rewind($fp);
var_dump(fread($fp, 100));
fclose($fp);
echo file_get_contents($file), "\n";
unlink($file);
