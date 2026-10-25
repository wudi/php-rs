<?php
// parse_unix_address (xp_socket.c:588): a unix path longer than sun_path
// minus its NUL is truncated with an E_NOTICE naming the caller. The bind
// itself fails (no such directory), so no socket file is left behind.
error_reporting(E_ALL);
set_error_handler(function ($errno, $msg) {
    echo $msg, "\n";
    return true;
}, E_NOTICE);
$dir = sys_get_temp_dir() . '/php-rs-no-such-dir';
stream_socket_server("unix://$dir/" . str_repeat("a", 200), $errno, $errstr);
var_dump($errno, $errstr);
