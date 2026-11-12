<?php
// Extracted behavior of http_redirect_userinfo_whatwg_decode.phpt, with a
// local child server instead of the php-src ServerClientTestCase helper.
if (($argv[1] ?? '') === 'server') {
    $server = stream_socket_server('tcp://127.0.0.1:0');
    $addr = stream_socket_get_name($server, false);
    echo $addr, "\n";
    flush();
    $locations = ["http://+@$addr/b", "http://a:+@$addr/d"];
    for ($n = 0; $n < 4; $n++) {
        $conn = stream_socket_accept($server, 5);
        if (!$conn) exit(1);
        $auth = '';
        fgets($conn);
        while (($line = trim(fgets($conn))) !== '') {
            if (stripos($line, 'Authorization:') === 0) $auth = $line;
        }
        if ($n % 2 === 0) {
            fwrite($conn, "HTTP/1.1 302 Found\r\nLocation: {$locations[$n / 2]}\r\nContent-Length: 0\r\n\r\n");
        } else {
            fwrite($conn, "HTTP/1.1 200 OK\r\nContent-Length: " . strlen($auth) . "\r\n\r\n$auth");
        }
        fclose($conn);
    }
    fclose($server);
    exit(0);
}
$process = proc_open([PHP_BINARY, '-n', __FILE__, 'server'], [1 => ['pipe', 'w']], $pipes);
$addr = trim(fgets($pipes[1]));
$ctx = stream_context_create(['http' => ['follow_location' => 1, 'uri_parser_class' => Uri\WhatWg\Url::class]]);
foreach (['a', 'c'] as $path) {
    echo file_get_contents("http://$addr/$path", false, $ctx), "\n";
    var_dump(bin2hex(chr(43)));
}
fclose($pipes[1]);
var_dump(proc_close($process));
