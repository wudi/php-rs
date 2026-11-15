<?php
$dir = sys_get_temp_dir() . '/php-rs-stat-slots-' . getmypid();
mkdir($dir);
$a = $dir . '/a';
$b = $dir . '/b';
file_put_contents($a, 'a');
file_put_contents($b, 'b');

function writeInChild($path, $contents) {
    $command = [PHP_BINARY, '-n', '-r', 'file_put_contents($argv[1], $argv[2]);', $path, $contents];
    $child = proc_open($command, [], $pipes);
    $status = proc_close($child);
    if ($status !== 0) {
        exit($status);
    }
}

var_dump(filemtime($a) > 0, filesize($a));
writeInChild($a, 'aa');
var_dump(filesize($a), filesize($b), filesize($a));

lstat($a);
writeInChild($a, 'aaa');
var_dump(filesize($a));
clearstatcache(false, $b);
var_dump(filesize($a));

unlink($a);
unlink($b);
rmdir($dir);
