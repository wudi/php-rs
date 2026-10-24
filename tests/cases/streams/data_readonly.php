<?php
// data:// is read-only whatever the mode (memory.c:743), and
// file_put_contents reports it with its own warning shapes (file.c:495).
var_dump(file_put_contents('data://text/plain,cccc', 'data'));
var_dump(file_put_contents('data://text/plain,cccc', ['ab', 'cd']));
var_dump(file_put_contents('data://text/plain,cccc', ''));
$f = fopen('data://text/plain,cccc', 'r+');
var_dump(fwrite($f, 'x'));
var_dump(fread($f, 10));
