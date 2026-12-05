<?php
$path = tempnam(sys_get_temp_dir(), 'cloexec_');
$lock = fopen($path, 'ce');
flock($lock, LOCK_EX);

$process = proc_open([PHP_BINARY, '-n', '-r', 'fgets(STDIN);'], [0 => ['pipe', 'r']], $pipes);
fclose($lock);

$other = fopen($path, 'c');
var_dump(flock($other, LOCK_EX | LOCK_NB));
fclose($other);

fclose($pipes[0]);
var_dump(proc_close($process));
unlink($path);
