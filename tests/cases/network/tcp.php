<?php
// TCP transports in one process: listen on port 0, connect to the port the
// kernel picked, accept, and echo.  Resource ids and the ephemeral port are
// normalised because the suite compares merged stdout+stderr byte for byte.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

$srv = stream_socket_server("tcp://127.0.0.1:0", $errno, $errstr);
var_dump(norm(print_r($srv, true)), $errno, $errstr);
$name = stream_socket_get_name($srv, false);
echo norm($name), "\n";
var_dump(stream_get_meta_data($srv)["stream_type"]);

$c = stream_socket_client("tcp://$name", $e, $m, 2);
var_dump(norm(print_r($c, true)), $e, $m);
$a = stream_socket_accept($srv, 2, $peer);
echo norm((string) $peer), "\n";
var_dump(norm(print_r($a, true)));

// fwrite/fread/fgets and the meta data of a socket
var_dump(fwrite($c, "hello\n"));
var_dump(fgets($a));
var_dump(fwrite($a, "world\n"));
var_dump(fread($c, 100));
$md = stream_get_meta_data($c);
echo norm(json_encode([
    "timed_out" => $md["timed_out"],
    "blocked" => $md["blocked"],
    "eof" => $md["eof"],
    "stream_type" => $md["stream_type"],
    "mode" => $md["mode"],
    "seekable" => $md["seekable"],
    "uri" => $md["uri"],
])), "\n";

// fseek/ftruncate/rewind on a socket
var_dump(fseek($c, 0, SEEK_CUR));
var_dump(ftell($c));
var_dump(ftruncate($c, 0));

// a peer close shows up as eof
fclose($a);
var_dump(fread($c, 10));
var_dump(feof($c));
var_dump(stream_get_meta_data($c)["eof"]);
fclose($c);
fclose($srv);

// server with BIND only: no listening socket, so ops fail
$u = stream_socket_server("tcp://127.0.0.1:0", $e, $s, STREAM_SERVER_BIND);
var_dump(norm(print_r($u, true)), $e, $s);
var_dump(fwrite($u, "x"));
// no fread here: the reference polls a listening socket for the full
// default_socket_timeout (60 s) and the suite has no time for that

// a client that never connects keeps socket == -1
$n = stream_socket_client("tcp://127.0.0.1:1", $e, $s, 2, 0);
var_dump(norm(print_r($n, true)), $e, $s);
var_dump(fwrite($n, "x"));

// connect failures
$bad = stream_socket_client("tcp://127.0.0.1:1", $e, $s, 2);
var_dump($bad, $e, $s);
$bad = stream_socket_client("nosuch://127.0.0.1:1", $e, $s, 2);
var_dump($bad, $e, $s);
$bad = stream_socket_server("tcp://127.0.0.1:1", $e, $s);
var_dump($bad, $e, $s);

// fsockopen against a listening server
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$port = (int) substr(stream_socket_get_name($srv, false), strrpos(stream_socket_get_name($srv, false), ":") + 1);
$f = fsockopen("127.0.0.1", $port, $e, $m, 2);
var_dump(norm(print_r($f, true)), $e, $m);
$a = stream_socket_accept($srv, 2);
fwrite($f, "fsock\n");
var_dump(fgets($a));
fclose($f);
fclose($a);
fclose($srv);

// socketpair
[$p1, $p2] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
var_dump(norm(print_r($p1, true)), norm(print_r($p2, true)));
fwrite($p1, "pair");
var_dump(fread($p2, 10));
var_dump(stream_get_meta_data($p1)["stream_type"]);
var_dump(stream_socket_get_name($p1, false));
var_dump(stream_socket_shutdown($p1, STREAM_SHUT_WR));
var_dump(fread($p2, 10));
var_dump(feof($p2));

var_dump(stream_get_transports());
