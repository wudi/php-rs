<?php
// requires: soap

if (($argv[1] ?? '') === '--serve') {
    $listener = stream_socket_server('tcp://127.0.0.1:0');
    $address = stream_socket_get_name($listener, false);
    echo $address, "\n";
    flush();
    $connections = [];
    $next = 0;
    while (true) {
        $read = [$listener, ...array_values($connections)];
        $write = $except = null;
        if (!stream_select($read, $write, $except, 5)) {
            exit(1);
        }
        foreach ($read as $socket) {
            if ($socket === $listener) {
                $connections[++$next] = stream_socket_accept($listener, 0);
                continue;
            }
            $id = array_search($socket, $connections, true);
            $line = fgets($socket);
            if ($line === false) {
                unset($connections[$id]);
                fclose($socket);
                continue;
            }
            [$method, $path] = explode(' ', $line);
            $length = 0;
            $clientClose = false;
            while (($line = fgets($socket)) !== false && $line !== "\r\n") {
                if (str_starts_with($line, 'Content-Length:')) {
                    $length = (int) substr($line, 15);
                }
                if (strcasecmp(trim($line), 'Connection: close') === 0) {
                    $clientClose = true;
                }
            }
            $request = $length > 0 ? stream_get_contents($socket, $length) : '';
            if ($path === '/dir/redirect' || $path === '/dir/x') {
                $redirect = $path === '/dir/redirect'
                    ? "302 Found\r\nLocation: x\r\nContent-Length: 4\r\n\r\nhop1"
                    : "307 Temporary Redirect\r\nLocation: //$address/redirect-target\r\n"
                        . "Transfer-Encoding: chunked\r\n\r\n4\r\nhop2\r\n0\r\n\r\n";
                fwrite($socket, "HTTP/1.1 $redirect");
                continue;
            }

            $body = $path === '/redirect-target' ? "$id:$method:$request" : (string) $id;
            $serverClose = $clientClose || $path === '/close' || $path === '/last';
            $connection = $serverClose ? "Connection: close\r\n" : '';
            $response = match ($path) {
                '/chunked' => "Transfer-Encoding: chunked\r\n\r\n"
                    . dechex(strlen($body)) . ";tag=test\r\n$body\r\n0\r\nX-Checksum: done\r\n\r\n",
                '/empty' => "Content-Length: 0\r\n\r\n",
                '/unframed' => "\r\n$body",
                default => "Content-Length: " . strlen($body) . "\r\n\r\n$body",
            };
            fwrite($socket, "HTTP/1.1 200 OK\r\n$connection$response");
            if ($serverClose || $path === '/hangup') {
                unset($connections[$id]);
                fclose($socket);
            }
            if ($path === '/last') {
                exit;
            }
        }
    }
}

$server = proc_open(
    [PHP_BINARY, '-n', __FILE__, '--serve'],
    [0 => ['pipe', 'r'], 1 => ['pipe', 'w']],
    $pipes,
);
fclose($pipes[0]);
stream_set_timeout($pipes[1], 5);
$location = 'http://' . trim(fgets($pipes[1]));
$options = ['location' => $location, 'uri' => 'urn:test', 'connection_timeout' => 2];
$call = static function (SoapClient $client, string $path) use ($location): void {
    try {
        var_dump($client->__doRequest('test', $location . '/' . $path, 'urn:test', SOAP_1_1));
    } catch (SoapFault $error) {
        echo $error->faultstring, "\n";
    }
};

try {
    $client = new SoapClient(null, $options);
    $call($client, 'size');
    $clone = clone $client;
    $client->__construct(null, $options);
    $call($client, 'size');
    $call($clone, 'size');
    $call($client, 'size');
    $call($client, 'dir/redirect');
    unset($clone);
    foreach (['size', 'chunked', 'empty', 'close', 'hangup'] as $path) {
        $call($client, $path);
    }
    usleep(50000);
    $call($client, 'size');

    $disabled = new SoapClient(null, $options + ['keep_alive' => false]);
    $call($disabled, 'size');
    $call($disabled, 'size');

    $limited = new SoapClient(null, $options + ['stream_context' => stream_context_create([
        'http' => ['max_redirects' => '1'],
    ])]);
    $limited->__setLocation($location . '/dir/redirect');
    try {
        $limited->ping();
    } catch (SoapFault $error) {
        echo $error->faultstring, "\n";
    }
    $call($limited, 'size');

    $call($client, 'unframed');
    $client->__setLocation($location . '/unframed');
    try {
        $client->ping();
    } catch (SoapFault $error) {
        echo $error->faultstring, "\n";
    }
    $call($client, 'last');
} finally {
    fclose($pipes[1]);
    proc_close($server);
}
