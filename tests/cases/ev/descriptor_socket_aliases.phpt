--TEST--
EvIo stream and Socket aliases share descriptor blocking across import, export and release
--EXTENSIONS--
ev
sockets
--FILE--
<?php
function reportModes(string $label, $stream, $first, $second): void {
    printf("%s stream=%d first=%d second=%d\n", $label,
        stream_get_meta_data($stream)['blocked'],
        stream_get_meta_data($first)['blocked'],
        stream_get_meta_data($second)['blocked']);
}

$read = static function (EvIo $watcher, int $events): void {
    $watcher->stop();
    $view = $watcher->fd;
    printf("read event=%d data=%s\n", $events, fread($view, 5));
    fclose($view);
};

[$stream, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$socket = socket_import_stream($stream);
$viaStream = EvIo::createStopped($stream, Ev::READ, $read);
$viaSocket = EvIo::createStopped($socket, Ev::READ, $read);
unset($socket);
$fromStream = $viaStream->fd;
$fromSocket = $viaSocket->fd;
stream_set_blocking($fromStream, false);
reportModes('imported', $stream, $fromStream, $fromSocket);
stream_set_blocking($fromSocket, true);
reportModes('imported', $stream, $fromStream, $fromSocket);

fwrite($peer, 'hello');
$viaSocket->start();
Ev::run(Ev::RUN_NOWAIT);
fclose($fromStream);
fclose($fromSocket);
fclose($stream);
fclose($peer);

socket_create_pair(AF_UNIX, SOCK_STREAM, 0, $pair);
[$socket, $peer] = $pair;
unset($pair);
$beforeExport = EvIo::createStopped($socket, Ev::READ, $read);
$first = $beforeExport->fd;
stream_set_blocking($first, false);
$stream = socket_export_stream($socket);
$afterExport = EvIo::createStopped($stream, Ev::READ, $read);
$second = $afterExport->fd;
reportModes('exported', $stream, $first, $second);
socket_set_block($socket);
reportModes('socket reset', $stream, $first, $second);
unset($socket);
stream_set_blocking($first, false);
reportModes('released', $stream, $first, $second);
stream_set_blocking($second, true);
reportModes('released', $stream, $first, $second);

socket_write($peer, 'world');
$beforeExport->start();
Ev::run(Ev::RUN_NOWAIT);
fclose($first);
fclose($second);
fclose($stream);
socket_close($peer);
--EXPECT--
imported stream=1 first=0 second=0
imported stream=1 first=1 second=1
read event=1 data=hello
exported stream=1 first=0 second=0
socket reset stream=1 first=1 second=1
released stream=1 first=0 second=0
released stream=1 first=1 second=1
read event=1 data=world
