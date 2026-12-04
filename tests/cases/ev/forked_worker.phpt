--TEST--
An Ev loop is rebuilt after fork and the parent observes the worker exit status
--EXTENSIONS--
ev
pcntl
--FILE--
<?php
$loop = EvLoop::defaultLoop();
$fork = new EvFork(static function (EvFork $watcher, int $events) use ($loop): void {
    printf("child loop rebuilt %s\n", $events === 131072 && $watcher->getLoop() === $loop ? 'yes' : 'no');
    $watcher->stop();
});
$fork->stop();
$pid = pcntl_fork();
if ($pid === 0) {
    $loop->loopFork();
    $fork->start();
    $loop->run(Ev::RUN_NOWAIT);
    exit(23);
}
if ($pid < 0) {
    throw new RuntimeException('worker fork failed');
}

$deadline = $loop->timer(2., 0., static function () use ($loop): void {
    echo "worker deadline expired\n";
    $loop->stop();
});
$worker = EvChild::createStopped(0, false, static function (EvChild $watcher, int $events) use ($pid, $deadline): void {
    $reaped = $events === Ev::CHILD && $watcher->rpid === $pid && pcntl_wifexited($watcher->rstatus);
    printf("worker exit %d\n", $reaped ? pcntl_wexitstatus($watcher->rstatus) : -1);
    $watcher->stop();
    $deadline->stop();
});
$worker->set($pid, false);
$stopped = !$worker->is_active && !$fork->is_active;
$worker->start();
$loop->run();
var_dump($stopped, $worker->pid === $pid, $loop->pending);
pcntl_waitpid($pid, $status);
?>
--EXPECT--
child loop rebuilt yes
worker exit 23
bool(true)
bool(true)
int(0)
