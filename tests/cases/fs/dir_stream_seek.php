<?php
// a directory stream has no stat and its only seek is rewinddir()
// (plain_wrapper.c:1098-1108)
$d = sys_get_temp_dir() . "/fsprobe_dirseek_" . getmypid();
@mkdir($d);
file_put_contents("$d/a.txt", "x");
$h = opendir($d);
var_dump(fstat($h));
while (readdir($h) !== false) {}
var_dump(fseek($h, 20));
$names = [];
while (($n = readdir($h)) !== false) { $names[] = $n; }
sort($names);
var_dump($names);
var_dump(fseek($h, 20, SEEK_END));
// ftell() on a dir stream reports uninitialized stream->position in php,
// so it is not compared here
var_dump(rewind($h));
closedir($h);
unlink("$d/a.txt");
rmdir($d);
