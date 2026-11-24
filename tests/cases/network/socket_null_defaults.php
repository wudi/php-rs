<?php
// Z_PARAM_LONG_OR_NULL: an omitted or null length/port means "not passed"
socket_create_pair(AF_UNIX, SOCK_STREAM, 0, $p);
var_dump(socket_write($p[0], "hello"));
var_dump(socket_write($p[0], "hello", null));
var_dump(socket_write($p[0], "hello", 2));
$buf = '';
socket_recv($p[1], $buf, 100, 0);
var_dump($buf);

$s = socket_create(AF_INET, SOCK_STREAM, SOL_TCP);
try {
    socket_connect($s, '127.0.0.1');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    socket_sendto($s, 'x', 1, 0, '127.0.0.1');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
