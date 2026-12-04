--TEST--
Ev cleans up discarded callback results before continuing event dispatch or scheduling
--EXTENSIONS--
ev
--FILE--
<?php
class JobResult {
    public function __destruct() {
        echo "closing result\n";
        throw new RuntimeException('cleanup failed');
    }
}

$loop = new EvLoop();
$second = $loop->timer(60, 0, static function (): void {
    echo "second task\n";
});
$first = $loop->timer(60, 0, static function (): JobResult {
    echo "first task\n";
    return new JobResult();
});
$second->feed(Ev::CUSTOM);
$first->feed(Ev::CUSTOM);
try {
    $loop->invokePending();
} catch (RuntimeException $error) {
    echo 'caught ', $error->getMessage(), "\n";
}
var_dump($second->is_pending);
$second->feed(Ev::CUSTOM);
$loop->invokePending();

class ScheduleResult {
    public function __construct(private EvPeriodic $watcher) {}

    public function __destruct() {
        echo 'discarded schedule result while active=', (int) $this->watcher->is_active, "\n";
    }
}

$periodic = EvPeriodic::createStopped(0, 0, static function (EvPeriodic $watcher): ScheduleResult {
    return new ScheduleResult($watcher);
}, static function (): void {});
$periodic->start();
$periodic->stop();
?>
--EXPECTF--
first task
closing result

Warning: EvLoop::invokePending(): Stopping event loop because of uncaught exception in the callback in %s on line %d

Warning: EvLoop::invokePending(): Stopping event loop because of uncaught exception in the callback in %s on line %d
caught cleanup failed
bool(false)
second task
discarded schedule result while active=0
