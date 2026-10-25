<?php
// bug76857: a scheme no wrapper claims falls back to the plain-files wrapper,
// which expands the whole URL against the cwd (filestat.c:768,
// plain_wrapper.c:1168), so `..` climbs back out of `host/`.
$dir = sys_get_temp_dir() . '/b76857_' . getmypid();
@mkdir($dir);
file_put_contents("$dir/data.txt", 'test data');
chdir($dir);
var_dump(file_exists('foobar://host/../../data.txt'));
var_dump(file_get_contents('foobar://host/../../data.txt', false, null, 0, 10));
// one `..` only pops `host`, leaving `<cwd>/foobar:/data.txt`
var_dump(file_exists('foobar://host/../data.txt'));
chdir(sys_get_temp_dir());
unlink("$dir/data.txt");
rmdir($dir);
