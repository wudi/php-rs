--TEST--
Ev handles a worker exit and an operating-system signal on the default loop
--EXTENSIONS--
ev
pcntl
posix
--FILE--
<?php
$loop = EvLoop::defaultLoop();
$signalReceived = false;
$workerExited = false;
$deadline = $loop->timer(3., 0., static function () use ($loop) {
    echo "deadline expired\n";
    $loop->stop();
});
$signal = $loop->signal(SIGUSR1, static function ($watcher, $events) use (&$signalReceived, &$workerExited, $deadline) {
    $signalReceived = $events === Ev::SIGNAL;
    $watcher->stop();
    if ($workerExited) {
        $deadline->stop();
    }
});
$pid = pcntl_fork();
if ($pid === 0) {
    exit(23);
}
if ($pid < 0) {
    throw new RuntimeException('fork failed');
}
$worker = $loop->child($pid, false, static function ($watcher, $events) use ($pid, &$workerExited, &$signalReceived, $deadline) {
    $workerExited = $events === Ev::CHILD && $watcher->rpid === $pid && pcntl_wexitstatus($watcher->rstatus) === 23;
    $watcher->stop();
    if ($signalReceived) {
        $deadline->stop();
    }
});
posix_kill(posix_getpid(), SIGUSR1);
Ev::run();
var_dump($signalReceived, $workerExited);
?>
--EXPECT--
bool(true)
bool(true)
