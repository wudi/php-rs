<?php
// streamsfuncs.c: a non-finite timeout is a ValueError in both socket entry
// points, checked before the stream is even looked at.
$socket = stream_socket_server('tcp://127.0.0.1:0', $errno, $errstr);
foreach ([NAN, -NAN, INF, -INF] as $value) {
    try {
        stream_socket_accept($socket, $value);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
fclose($socket);
foreach ([NAN, -NAN, INF, -INF] as $value) {
    try {
        stream_socket_client('tcp://127.0.0.1:1', timeout: $value);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
