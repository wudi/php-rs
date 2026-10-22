<?php
// ssl:// / tls:// transports.  A TLS handshake blocks, so the server runs in a
// child process started with the same interpreter; it prints the address it
// bound, the client connects to it, and both outputs are compared.
function norm(string $s): string
{
    $s = preg_replace('/resource\(\d+\)/', 'resource(N)', $s);
    $s = preg_replace('/Resource id #\d+/', 'Resource id #N', $s);
    return preg_replace('/127\.0\.0\.1:\d+/', '127.0.0.1:PORT', $s);
}

if (($argv[1] ?? "") === "server") {
    $ctx = stream_context_create([
        "ssl" => [
            "local_cert" => __DIR__ . "/fixtures/cert.pem",
            "local_pk" => __DIR__ . "/fixtures/key.pem",
            "verify_peer" => false,
        ],
    ]);
    $srv = stream_socket_server(
        "ssl://127.0.0.1:0",
        $e,
        $m,
        STREAM_SERVER_BIND | STREAM_SERVER_LISTEN,
        $ctx,
    );
    echo stream_socket_get_name($srv, false), "\n";
    flush();
    $c = stream_socket_accept($srv, 5);
    if ($c) {
        echo "server stream: ", stream_get_meta_data($c)["stream_type"], "\n";
        $d = fgets($c);
        echo "server got: ", $d;
        fwrite($c, "pong\n");
        fclose($c);
    } else {
        echo "accept failed\n";
    }
    exit(0);
}

function spawn_server(): array
{
    $p = proc_open(
        [PHP_BINARY, __FILE__, "server"],
        [1 => ["pipe", "w"], 2 => ["pipe", "w"]],
        $pipes,
    );
    $addr = trim(fgets($pipes[1]));
    return [$p, $pipes, $addr];
}

// 1. a full ssl:// round trip with verification off
[$p, $pipes, $addr] = spawn_server();
$ctx = stream_context_create(["ssl" => ["verify_peer" => false, "verify_peer_name" => false]]);
$c = stream_socket_client("ssl://$addr", $e, $m, 3, STREAM_CLIENT_CONNECT, $ctx);
var_dump(norm(print_r($c, true)), $e, $m);
var_dump(stream_get_meta_data($c)["stream_type"]);
var_dump(stream_get_meta_data($c)["uri"] === "ssl://$addr");
fwrite($c, "ping\n");
var_dump(fgets($c));
var_dump(fread($c, 10));
var_dump(feof($c));
fclose($c);
echo norm(stream_get_contents($pipes[1]));
echo norm(stream_get_contents($pipes[2]));
proc_close($p);

// 2. a handshake against a plain TCP server fails; the OpenSSL error text
// cannot match, so only the class of failure is compared
$srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
$plain = stream_socket_get_name($srv, false);
$c = @stream_socket_client("ssl://$plain", $e, $m, 3);
var_dump($c, $e, $m);
var_dump(str_starts_with($e === 0 ? "errno 0" : "errno $e", "errno 0"));

// 3. connecting to a closed port fails before any TLS
$c = stream_socket_client("ssl://127.0.0.1:1", $e, $m, 2);
var_dump($c, $e, $m);
$c = stream_socket_client("tls://127.0.0.1:1", $e, $m, 2);
var_dump($c, $e, $m);

// 4. a stream that is not connected still reports the ssl ops label
$n = stream_socket_client("ssl://127.0.0.1:1", $e, $m, 2, 0);
var_dump(norm(print_r($n, true)), $e, $m);

// 5. the ssl transport is in stream_get_transports but is not an fopen wrapper
var_dump(in_array("ssl", stream_get_transports(), true));
var_dump(@fopen("ssl://127.0.0.1:1", "r"));
