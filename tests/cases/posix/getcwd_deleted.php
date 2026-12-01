<?php
// requires: posix
// posix_getcwd() and getcwd() must use the virtual request cwd.
$dir = sys_get_temp_dir() . '/php-rs-posix-getcwd-' . bin2hex(random_bytes(8));
$original = getcwd();
mkdir($dir);
chdir($dir);
var_dump(basename(posix_getcwd()) === basename($dir));
var_dump(getcwd() === posix_getcwd());
rmdir($dir);
var_dump(getcwd());
var_dump(posix_getcwd());
$error = posix_get_last_error();
var_dump(posix_strerror($error) === 'No such file or directory');
chdir($original);
var_dump(posix_getcwd() === $original, posix_get_last_error() === $error);
