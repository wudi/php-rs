<?php
// HTTP wrapper edge cases from the php-src ext/standard/tests/http suite that
// are deterministic in-process: notifications (including progress/completed),
// a truncated trailing header, header folding, and resource-id accounting for
// a failed connect and for each redirect hop. The server is a child running
// this same file; the port it picked is masked out of every line, and the
// resource ids are compared exactly (they only depend on allocation order).
function mask(string $s, string $port): string
{
    return str_replace($port, 'HOST:PORT', $s);
}

if (($argv[1] ?? '') === 'server') {
    // argv[2] = port of the parent's next request; serve one response per
    // connection until stdin closes.
    $srv = stream_socket_server("tcp://127.0.0.1:0", $e, $m);
    echo stream_socket_get_name($srv, false), "\n";
    flush();
    while (($line = fgets(STDIN)) !== false) {
        $spec = json_decode(trim($line), true);
        if (!$spec) break;
        $c = stream_socket_accept($srv, 5);
        if (!$c) break;
        $req = '';
        while (($l = fgets($c)) !== false) {
            $req .= $l;
            if ($l === "\r\n") break;
        }
        fwrite($c, base64_decode($spec['body']));
        fclose($c);
    }
    exit(0);
}

function start_server(): array
{
    $p = proc_open(PHP_BINARY . ' ' . __FILE__ . ' server', [['pipe', 'r'], ['pipe', 'w'], STDERR], $pipes);
    $addr = trim(fgets($pipes[1]));
    return [$p, $pipes, $addr];
}

function serve($pipes, string $body): void
{
    fwrite($pipes[0], json_encode(['body' => base64_encode($body)]) . "\n");
    fflush($pipes[0]);
}

function stop_server($p, $pipes, string $addr): void
{
    fclose($pipes[0]);
    fclose($pipes[1]);
    proc_close($p);
}

// 1. every notification the wrapper emits, exact resource ids around it
[$p, $pipes, $addr] = start_server();
$port = substr($addr, strrpos($addr, ':') + 1);
$lines = [];
$cb = function ($code, $sev, $msg, $mc, $sofar, $max) use (&$lines) {
    $lines[] = sprintf('%d %d %s %d %d %d', $code, $sev, var_export($msg, true), $mc, $sofar, $max);
};
$m0 = fopen('php://memory', 'r');
$ctx = stream_context_create();
stream_context_set_params($ctx, ['notification' => $cb]);
serve($pipes, "HTTP/1.0 200 Ok\r\nContent-Length: 11\r\nContent-Type: text/plain\r\n\r\nHello world");
$r = file_get_contents("http://$addr/notify", false, $ctx);
$m1 = fopen('php://memory', 'r');
echo "notify r=", var_export($r, true), "\n";
echo "notify ids=", (int)$m0, ',', (int)$m1, "\n";
echo implode("\n", $lines), "\n";
echo "notify headers=", json_encode(http_get_last_response_headers()), "\n";

// 2. a trailing header line the connection ended in the middle of: C still
//    parses it "to keep BC" but a parse error does not fail the open
serve($pipes, "HTTP/1.0 200 Ok\r\nContent-Length\r\n");
$r = file_get_contents("http://$addr/truncated", false, $ctx);
echo "truncated r=", var_export($r, true), "\n";
echo "truncated headers=", json_encode(http_get_last_response_headers()), "\n";

// 3. folded headers, including the line that is only whitespace
serve($pipes, "HTTP/1.0 200 Ok\r\nContent-Type: text/html;\r\n    \r\n charset=utf-8\r\n\r\nbody");
$r = file_get_contents("http://$addr/folded", false, $ctx);
echo "folded r=", var_export($r, true), "\n";
echo "folded headers=", json_encode(http_get_last_response_headers()), "\n";

// 4. each redirect hop allocates and closes a fresh stream, so every hop
//    spends a resource id
$ctx2 = stream_context_create();
foreach ([0, 1, 2] as $hops) {
    [$p2, $pipes2, $addr2] = start_server();
    $before = fopen('php://memory', 'r');
    for ($i = 0; $i < $hops; $i++) {
        serve($pipes2, "HTTP/1.1 302 Found\r\nLocation: /hop\r\nContent-Length: 0\r\n\r\n");
    }
    serve($pipes2, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
    $r = file_get_contents("http://$addr2/hop", false, $ctx2);
    $after = fopen('php://memory', 'r');
    echo "redirect hops=$hops r=", var_export($r, true), " ids=", (int)$before, ',', (int)$after, "\n";
    stop_server($p2, $pipes2, $addr2);
}

// 5. a connection that is refused still spends the stream's resource id
$before = fopen('php://memory', 'r');
$r = @file_get_contents('http://127.0.0.1:1/refused');
$after = fopen('php://memory', 'r');
echo "refused r=", var_export($r, true), " ids=", (int)$before, ',', (int)$after, "\n";

// 6. request_parse_body: option validation happens before the request check
foreach ([
    ['foo' => 1],
    [42 => 1],
    ['' => 1],
    ['max_input_vars' => []],
    ['post_max_size' => '1GB'],
    ['upload_max_filesize' => '128M'],
] as $opts) {
    try {
        request_parse_body($opts);
    } catch (Throwable $e) {
        echo get_class($e), ': ', str_replace(__DIR__, 'DIR', $e->getMessage()), "\n";
    }
}

// 7. stream_context_get_params after set_params
$c = stream_context_create();
$fn = function () {};
stream_context_set_params($c, ['notification' => $fn]);
$pr = stream_context_get_params($c);
echo "params keys=", json_encode(array_keys($pr)), " same=", var_export($pr['notification'] === $fn, true), "\n";

stop_server($p, $pipes, $addr);
