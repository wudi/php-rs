<?php
foreach ([["\0", "ok"], [__DIR__, "bad\0prefix"]] as [$dir, $prefix]) {
    try { tempnam($dir, $prefix); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
$dir = __DIR__ . '/standard_include_fixture';
mkdir($dir);
file_put_contents($dir . '/value.txt', 'include path');
$old = set_include_path($dir);
$f = fopen('value.txt', 'rb', true);
var_dump(stream_get_contents($f));
fclose($f);
// An include path must never turn a remote file:// authority into a local path.
set_error_handler(function ($severity, $message) {
    echo strstr($message, 'Remote host file access not supported') !== false ? "remote rejected\n" : "open failed\n";
    return true;
});
var_dump(fopen('file://standard_include_fixture/value.txt', 'rb', true));
restore_error_handler();
set_include_path($old);
unlink($dir . '/value.txt');
rmdir($dir);

$server = stream_socket_server('udp://127.0.0.1:0', $errno, $errstr, STREAM_SERVER_BIND);
$client = stream_socket_client('udp://' . stream_socket_get_name($server, false));
stream_set_timeout($server, 2);
var_dump(fwrite($client, 'udp'), fread($server, 3));
fclose($client);
fclose($server);
