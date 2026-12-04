--TEST--
EvIo can recover from an invalid descriptor while preserving a pending event
--EXTENSIONS--
ev
--FILE--
<?php
[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$io = EvIo::createStopped($reader, Ev::READ, static function (EvIo $io) use ($reader): void {
    echo 'received ', fread($reader, 4), "\n";
    $io->stop();
});
$io->feed(Ev::CUSTOM);
try {
    $io->set(fopen('php://temp', 'r+'), Ev::WRITE);
} catch (Exception $error) {
    echo $error->getMessage(), "\n";
}
var_dump($io->fd, $io->events, $io->is_active, $io->is_pending, $io->clear());
$io->set($reader, Ev::READ);
$io->start();
fwrite($writer, 'ping');
Ev::run(Ev::RUN_NOWAIT);
?>
--EXPECT--
Cannot fetch file descriptor from memory based stream
NULL
int(130)
bool(false)
bool(true)
int(16777216)
received ping
