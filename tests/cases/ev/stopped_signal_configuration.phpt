--TEST--
EvSignal can be reconfigured while stopped and reconstructed to handle a signal
--EXTENSIONS--
ev
pcntl
--FILE--
<?php
$callback = static function (EvSignal $watcher, int $revents): void {
    printf("signal matched=%d event=%d\n", $watcher->signum === SIGUSR1, $revents);
    $watcher->stop();
};

$watcher = EvSignal::createStopped(SIGUSR1, $callback);
$watcher->set(SIGUSR2);
var_dump($watcher->signum === SIGUSR2, $watcher->is_active);

$watcher->__construct(SIGUSR1, $callback);
Ev::feedSignalEvent(SIGUSR1);
Ev::run(Ev::RUN_NOWAIT);
?>
--EXPECT--
bool(true)
bool(false)
signal matched=1 event=1024
