--TEST--
EvLoop dispatches a loopback TCP request and cancels its deadline
--EXTENSIONS--
ev
--FILE--
<?php
$listener = stream_socket_server("tcp://127.0.0.1:0");
$client = stream_socket_client("tcp://" . stream_socket_get_name($listener, false));
stream_set_blocking($listener, false);
stream_set_blocking($client, false);

$loop = new EvLoop(data: 'HTTP');
$deadline = $loop->timer(2., 0., static function () use ($loop) {
    echo "deadline expired\n";
    $loop->stop();
});
$accept = $loop->io($listener, Ev::READ, static function ($watcher, $events) use ($listener) {
    $connection = stream_socket_accept($listener, 0.);
    stream_set_blocking($connection, true);
    stream_set_timeout($connection, 1);
    $request = fgets($connection);
    printf("%s read=%d %s", $watcher->getLoop()->data, $events, $request);
    fwrite($connection, "HTTP/1.0 204 No Content\r\n\r\n");
    $watcher->stop();
    fclose($connection);
});
$response = $loop->io($client, Ev::READ, static function ($watcher) use ($client, $deadline) {
    printf("%s\n", trim(fgets($client)));
    $watcher->stop();
    $deadline->stop();
});
fwrite($client, "GET /health HTTP/1.0\n");
$loop->run();
var_dump($accept->is_active, $response->is_active, $deadline->is_active, $loop->depth);
fclose($client);
fclose($listener);
?>
--EXPECT--
HTTP read=1 GET /health HTTP/1.0
HTTP/1.0 204 No Content
bool(false)
bool(false)
bool(false)
int(0)
