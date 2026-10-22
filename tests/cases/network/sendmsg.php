<?php
// socket_sendmsg/socket_recvmsg (ext/sockets/sendrecvmsg.c) and the
// conversions framework in conversions.c: the control-message registry,
// CMSG_SPACE sizing and the conversion error paths.
// The port the kernel picks is normalised away.
function norm(string $s): string
{
    return preg_replace('/\d{4,5}\b/', 'PORT', $s);
}

$c = socket_create(AF_INET, SOCK_DGRAM, SOL_UDP);
$s = socket_create(AF_INET, SOCK_DGRAM, SOL_UDP);
socket_bind($s, "127.0.0.1", 0);
socket_getsockname($s, $addr, $port);
var_dump($addr === "127.0.0.1", is_int($port));

var_dump(socket_sendmsg($c, ["iov" => ["ping"], "name" => [AF_INET, "127.0.0.1", $port]], 0));
var_dump(socket_recvmsg($s, $m, 10, 0));
var_dump($m["iov"], $m["flags"]);
echo norm(print_r($m["name"], true));

// an empty datagram still produces one (empty) iovec element
var_dump(socket_sendmsg($c, ["iov" => [""], "name" => [AF_INET, "127.0.0.1", $port]], 0));
var_dump(socket_recvmsg($s, $m, 10, 0));
var_dump($m["iov"]);

// the registry: a pair that is not registered, and the required keys
var_dump(socket_cmsg_space(SOL_SOCKET, SO_TIMESTAMP, 0) > 0);
try {
    socket_cmsg_space(12345, 1, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    socket_sendmsg($c, ["iov" => ["x"]]);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(@socket_sendmsg($c, ["control" => [["level" => 12345, "type" => 1, "data" => 1]]]));
var_dump(@socket_sendmsg($c, ["control" => [["level" => SOL_SOCKET, "type" => SO_TIMESTAMP]]]));
var_dump(@socket_sendmsg($c, ["name" => [AF_INET, "not.a.host", 1]]));

socket_close($c);
socket_close($s);
