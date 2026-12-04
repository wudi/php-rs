--TEST--
EvEmbed keeps the retiring loop readable on retarget and teardown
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
class ConnectorCleanup {
    public int $loopId;
    public WeakReference $watcher;

    public function __destruct() {
        $embed = $this->watcher->get();
        $old = $embed?->other;
        printf("retired: old=%d data=%d active=%d\n",
            $old instanceof EvLoop && spl_object_id($old) === $this->loopId, $old?->data === $this, $embed?->is_active);
    }
}

$backends = Ev::supportedBackends() & Ev::embeddableBackends();
$backend = $backends & -$backends;
$cleanup = new ConnectorCleanup();
$old = new EvLoop($backend, $cleanup);
$cleanup->loopId = spl_object_id($old);
$weak = WeakReference::create($old);
$outer = new EvLoop();
$embed = $outer->embed($old, static function (EvEmbed $embed): void {
    $embed->sweep();
});
$cleanup->watcher = WeakReference::create($embed);
unset($cleanup, $old);

$replacement = new EvLoop($backend);
[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$deadline = $outer->timer(2, 0, static function () use ($outer): void {
    echo "deadline expired\n";
    $outer->stop();
});
$read = $replacement->io($reader, Ev::READ, static function (EvIo $watcher, int $events) use ($reader, $deadline, $embed): void {
    printf("read=%d %s\n", $events === Ev::READ, fread($reader, 4));
    $watcher->stop();
    $deadline->stop();
    $embed->stop();
});

$embed->set($replacement);
var_dump($weak->get() === null, $embed->other === $replacement, $embed->is_active);
fwrite($writer, 'ping');
$outer->run();
fclose($reader);
fclose($writer);

$cleanup = new ConnectorCleanup();
$old = new EvLoop($backend, $cleanup);
$cleanup->loopId = spl_object_id($old);
$stopped = EvEmbed::createStopped($old, null);
$cleanup->watcher = WeakReference::create($stopped);
unset($cleanup, $old, $stopped);
?>
--EXPECT--
retired: old=1 data=1 active=1
bool(true)
bool(true)
bool(true)
read=1 ping
retired: old=1 data=1 active=0
