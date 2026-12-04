--TEST--
EvEmbed forwards readiness from a second event loop
--EXTENSIONS--
ev
--SKIPIF--
<?php
$backends = Ev::supportedBackends() & Ev::embeddableBackends();
if (!$backends) {
    die('skip no embeddable backend');
}
?>
--FILE--
<?php
$backends = Ev::supportedBackends() & Ev::embeddableBackends();
$backend = $backends & -$backends;
$inner = new EvLoop($backend);
$outer = EvLoop::defaultLoop();
[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
$deadline = $outer->timer(2., 0., static function () use ($outer) {
    echo "deadline expired\n";
    $outer->stop();
});
$io = $inner->io($reader, Ev::READ, static function ($watcher, $events) use ($reader, $outer, $deadline) {
    printf("read %d %s\n", $events, fread($reader, 4));
    $watcher->stop();
    $deadline->stop();
    $outer->stop();
});
$embed = new EvEmbed($inner, static function ($watcher, $events) {
    printf("embed %d\n", $events);
    $watcher->sweep();
});
$innerReference = WeakReference::create($inner);
var_dump(property_exists($embed, "other"), $embed->other === $inner);
unset($inner);
var_dump($innerReference->get() === $embed->other);
$send = $outer->timer(.02, 0., static function () use ($writer) {
    fwrite($writer, 'ping');
});
$outer->run();
$embed->stop();
$replacement = new EvLoop($backend);
$embed->set($replacement);
var_dump($innerReference->get() === null, $embed->other === $replacement);
fclose($reader);
fclose($writer);
?>
--EXPECT--
bool(true)
bool(true)
bool(true)
embed 65536
read 1 ping
bool(true)
bool(true)
