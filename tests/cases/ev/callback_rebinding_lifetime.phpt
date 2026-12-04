--TEST--
Ev keeps replaced retry callbacks and schedules until request shutdown
--EXTENSIONS--
ev
--FILE--
<?php
class RetryHandler {
    public function __construct(private string $name) {}
    public function __invoke(EvTimer $watcher): void {
        echo 'run ', $this->name, "\n";
    }
    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

class RetrySchedule {
    public function __construct(private string $name) {}
    public function __invoke(EvPeriodic $watcher, float $now): float {
        echo 'schedule ', $this->name, "\n";
        return $now + 60.0;
    }
    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

$loop = new EvLoop();
$handler = new RetryHandler('old handler');
$oldHandler = WeakReference::create($handler);
$timer = $loop->timer(0.0, 0.0, $handler);
ob_start();
debug_zval_dump($handler);
preg_match('/refcount\((\d+)\)/', ob_get_clean(), $counts);
echo "handler refs ", $counts[1], "\n";
unset($handler);
$loop->run(Ev::RUN_NOWAIT);

echo "replace handler\n";
$timer->setCallback(new RetryHandler('new handler'));
var_dump($oldHandler->get() !== null);
$timer->set(0.0, 0.0);
$timer->start();
$loop->run(Ev::RUN_NOWAIT);
unset($timer);

$periodic = EvPeriodic::createStopped(0.0, 0.0, new RetrySchedule('old schedule'), static function (): void {});
$periodic->start();
$periodic->stop();
echo "replace schedule\n";
$periodic->set(0.0, 0.0, new RetrySchedule('new schedule'));
$periodic->start();
$periodic->stop();
echo "clear schedule\n";
$periodic->set(0.0, 0.0, null);
unset($periodic);

register_shutdown_function(static function () use ($oldHandler): void {
    echo "shutdown\n";
    var_dump($oldHandler->get() !== null);
});
echo "done\n";
--EXPECT--
handler refs 4
run old handler
replace handler
bool(true)
run new handler
release new handler
schedule old schedule
replace schedule
schedule new schedule
clear schedule
done
shutdown
bool(true)
release old handler
release old schedule
release new schedule
