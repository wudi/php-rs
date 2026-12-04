--TEST--
Ev retains a superseded job after the PHP watcher is released
--EXTENSIONS--
ev
--FILE--
<?php
class JobPayload {
    public function __construct(private string $name) {}

    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

class Queue {
    public function flush(): void {
        echo "flush queued job\n";
    }
}

$timer = new EvTimer(0, 0, [new Queue(), 'flush'], new JobPayload('queued'));
$timer->__construct(0, 0, static function (): void {
    echo "flush replacement\n";
}, new JobPayload('replacement'));
unset($timer);
echo "run queue\n";
Ev::run(Ev::RUN_NOWAIT);
echo "finished\n";
?>
--EXPECT--
release replacement
run queue
flush queued job
finished
release queued
