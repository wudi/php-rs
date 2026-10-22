<?php
// fsockopen/pfsockopen (ext/standard/fsock.c): the xport client without a
// context argument, its timeout validation, and the persistent list.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

// an out-of-range timeout is a ValueError before any address parsing
foreach ([NAN, INF, -2.0, 1e300] as $t) {
    try {
        fsockopen("localhost", 80, $e, $m, $t);
    } catch (Throwable $x) {
        echo get_class($x), ": ", $x->getMessage(), "\n";
    }
    try {
        stream_socket_client("tcp://127.0.0.1:1", $e, $m, $t);
    } catch (Throwable $x) {
        echo get_class($x), ": ", $x->getMessage(), "\n";
    }
}

// an unknown transport, a bad address, and connect failures.  $errno is left
// unset for the transport failure (fsock.c's `err` is never assigned), so it
// is not compared.
$r = fsockopen("invalid://127.0.0.1", 31337, $e, $m, 1);
var_dump($r, $m);
$r = fsockopen("tcp://127.0.0.1:", 0, $e, $m, 1);
var_dump($r, $e, $m);
$r = fsockopen("tcp://127.0.0.1", 1, $e, $m, 1);
var_dump($r, $e, $m);
$r = fsockopen("unix:///tmp/php-rs-no-such.sock", -1, $e, $m, 1);
var_dump($r, $e, $m);

// a TCP round trip through fsockopen with the address in $port
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$port = (int) substr($name, strrpos($name, ":") + 1);
$f = fsockopen("127.0.0.1", $port, $e, $m, 1);
var_dump(norm(print_r($f, true)), $e, $m);
var_dump(stream_get_meta_data($f)["uri"] === "127.0.0.1:$port");
$a = stream_socket_accept($srv, 1);
fwrite($f, "hello\n");
var_dump(fgets($a));
fclose($f);
fclose($a);
fclose($srv);

// UDP never reports a connection error
$u = stream_socket_server("udp://127.0.0.1:0", $e, $m, STREAM_SERVER_BIND);
$uname = stream_socket_get_name($u, false);
$d = fsockopen("udp://$uname", -1, $e, $m, 1);
var_dump(norm(print_r($d, true)), $e, $m);
var_dump(stream_get_meta_data($d)["stream_type"]);
fwrite($d, "ping");
var_dump(stream_socket_recvfrom($u, 10));
fclose($d);
fclose($u);

// pfsockopen: every handle to one id is the same resource, and closing any of
// them closes the socket for all of them
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$p = pfsockopen("tcp://$name", -1, $e, $m, 1);
$p2 = pfsockopen("tcp://$name", -1, $e, $m, 1);
var_dump($p === $p2, get_resource_type($p), get_debug_type($p2));
$a = stream_socket_accept($srv, 1);
fwrite($p, "one\n");
var_dump(fgets($a));
fclose($p);
var_dump(get_resource_type($p2));
try {
    fwrite($p2, "two\n");
} catch (Throwable $x) {
    echo get_class($x), ": ", $x->getMessage(), "\n";
}
// a fresh open after the close is a new connection
$p3 = pfsockopen("tcp://$name", -1, $e, $m, 1);
var_dump(get_resource_type($p3), $p3 === $p);
var_dump((bool) stream_socket_accept($srv, 1));
fclose($p3);
fclose($srv);

// the same through stream_socket_client's STREAM_CLIENT_PERSISTENT flag
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$flags = STREAM_CLIENT_CONNECT | STREAM_CLIENT_PERSISTENT;
$c = stream_socket_client("tcp://$name", $e, $m, 1, $flags);
$c2 = stream_socket_client("tcp://$name", $e, $m, 1, $flags);
var_dump($c === $c2, get_resource_type($c));
fclose($c);
fclose($srv);

// STREAM_CLIENT_ASYNC_CONNECT returns before the handshake and lets the
// connection complete in the background
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$name = stream_socket_get_name($srv, false);
$c = stream_socket_client("tcp://$name", $e, $m, 1, STREAM_CLIENT_ASYNC_CONNECT);
var_dump(norm(print_r($c, true)), $e, $m);
usleep(200000);
$a = stream_socket_accept($srv, 2);
var_dump((bool) $a);
fwrite($c, "async\n");
var_dump(fgets($a));
fclose($c);
fclose($a);
fclose($srv);

// an async connect to a dead port only fails on the later write
$c = stream_socket_client("tcp://127.0.0.1:1", $e, $m, 1, STREAM_CLIENT_ASYNC_CONNECT);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(@fwrite($c, "x"));
