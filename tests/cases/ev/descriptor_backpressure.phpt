--TEST--
EvIo descriptor streams report partial nonblocking writes before socket backpressure
--EXTENSIONS--
ev
sockets
--FILE--
<?php
[$local, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$socket = socket_import_stream($local);
if (!socket_set_option($socket, SOL_SOCKET, SO_SNDBUF, 4096)) {
    throw new RuntimeException('unable to set the socket send buffer');
}
stream_set_blocking($peer, false);
$payload = str_repeat('payload!', 1 << 17);

$watcher = new EvIo($local, Ev::WRITE, static function (EvIo $watcher, int $events) use ($peer, $payload): void {
    $watcher->stop();
    printf("writable event=%d\n", $events);
    $descriptor = $watcher->fd;
    stream_set_blocking($descriptor, false);

    $written = fwrite($descriptor, $payload);
    var_dump(is_int($written) && $written > 0 && $written < strlen($payload));
    var_dump(fwrite($descriptor, 'blocked'));
    $received = stream_get_contents($peer);
    var_dump($written === strlen($received));
    var_dump($received === substr($payload, 0, (int) $written));

    var_dump(fwrite($descriptor, 'ok'));
    echo stream_get_contents($peer), "\n";
    fclose($descriptor);
});
Ev::run(Ev::RUN_ONCE);
--EXPECT--
writable event=2
bool(true)
int(0)
bool(true)
bool(true)
int(2)
ok
