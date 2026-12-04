--TEST--
Callback-free EvEmbed retains manual pending events and forwards inner I/O
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (!(Ev::supportedBackends() & Ev::embeddableBackends())) {
    die('skip no embeddable backend');
}
?>
--FILE--
<?php
$backends = Ev::supportedBackends() & Ev::embeddableBackends();
$inner = new EvLoop($backends & -$backends);
$outer = EvLoop::defaultLoop();
$embed = EvEmbed::createStopped($inner, null);
$embed->feed(Ev::CUSTOM);
$embed->feed(Ev::EMBED);
var_dump($embed->is_pending, $embed->clear(), $embed->is_pending);

[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$deadline = $outer->timer(2, 0, static function () use ($outer): void {
    echo "deadline expired\n";
    $outer->stop();
});
$read = $inner->io($reader, Ev::READ, static function (EvIo $io) use ($reader, $outer, $deadline): void {
    echo 'inner read ', fread($reader, 4), "\n";
    $io->stop();
    $deadline->stop();
    $outer->stop();
});
$embed->start();
fwrite($writer, 'ping');
$outer->run();
$embed->stop();
?>
--EXPECT--
bool(true)
int(16842752)
bool(false)
inner read ping
