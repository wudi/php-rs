--TEST--
Ev callback updates use the original registration when loading a callback rebuilds the watcher
--EXTENSIONS--
ev
--FILE--
<?php
class DeferredHandler {
    public static function run(EvTimer $job): void {
        echo 'queued callback sees ', $job->data, "\n";
    }
}

$loop = EvLoop::defaultLoop();
$timer = $loop->timer(0, 0, static function (): void {
    echo "original callback\n";
}, 'original', 1);
$loader = static function (string $name) use ($timer): void {
    if ($name === 'QueuedJobHandler') {
        $timer->__construct(0, 0, static function (EvTimer $job): void {
            echo 'replacement callback sees ', $job->data, "\n";
        }, 'replacement', -1);
        class_alias(DeferredHandler::class, $name);
    }
};
spl_autoload_register($loader);
$timer->setCallback('QueuedJobHandler::run');
spl_autoload_unregister($loader);
$loop->run(Ev::RUN_NOWAIT);

class OldRetryPolicy {
    public static function next(EvPeriodic $job, float $now): float {
        echo 'deferred retry policy sees ', $job->data, "\n";
        return $now + 90;
    }
}

$handler = static function (EvPeriodic $job): void {
    echo 'dispatch ', $job->data, "\n";
};
$periodic = EvPeriodic::createStopped(0, 0, static fn (EvPeriodic $job, float $now) => $now + 60, $handler, 'original');
$loader = static function (string $name) use ($periodic, $handler): void {
    if ($name === 'QueuedRetryPolicy') {
        echo "rebuild retry\n";
        $periodic->__construct(0, 0, static function (EvPeriodic $job, float $now): float {
            echo 'replacement retry policy sees ', $job->data, "\n";
            return $now + 60;
        }, $handler, 'replacement');
        $periodic->stop();
        class_alias(OldRetryPolicy::class, $name);
    }
};
spl_autoload_register($loader);
$periodic->set(0, 0, 'QueuedRetryPolicy::next');
spl_autoload_unregister($loader);
echo "restart retry\n";
$periodic->start();
$periodic->feed(Ev::PERIODIC);
$loop->invokePending();
$periodic->stop();
--EXPECT--
queued callback sees replacement
replacement callback sees replacement
rebuild retry
replacement retry policy sees replacement
restart retry
replacement retry policy sees replacement
dispatch replacement
