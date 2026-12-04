--TEST--
EvPeriodic binds a job callback before its rescheduler and propagates handler exceptions
--EXTENSIONS--
ev
--FILE--
<?php
class QueueSchedule {
    public static function next(EvPeriodic $job, float $now): float {
        echo "schedule retry\n";
        return $now + 60;
    }
}

class FallbackSchedule {
    public static function next(EvPeriodic $job, float $now): float {
        echo "schedule fallback\n";
        return $now + 120;
    }
}

class RetryQueue extends QueueSchedule {
    public static function dispatch(EvPeriodic $job, int $events): void {
        echo 'dispatch ', $job->data, ' event=', $events, "\n";
    }

    public function register(EvLoop $loop, bool $stopped): EvPeriodic {
        if ($stopped) {
            return EvPeriodic::createStopped(0, 0, 'parent::next', 'self::dispatch', 'retry');
        }
        return $loop->periodic(0, 0, 'parent::next', 'self::dispatch', 'retry');
    }
}

$loop = new EvLoop();
$queue = new RetryQueue();
foreach ([false, true] as $stopped) {
    echo $stopped ? "stopped factory\n" : "loop factory\n";
    foreach (['self', 'parent', null] as $reject) {
        set_error_handler(static function (int $severity, string $message) use ($reject): bool {
            echo $message, "\n";
            if ($reject !== null && str_contains($message, '"' . $reject . '"')) {
                throw new RuntimeException('rejected ' . $reject);
            }
            return true;
        }, E_DEPRECATED);
        try {
            $job = $queue->register($loop, $stopped);
        } catch (RuntimeException $error) {
            echo $error->getMessage(), "\n";
            continue;
        } finally {
            restore_error_handler();
        }

        if ($stopped) {
            $job->start();
        }
        $job->feed(Ev::PERIODIC);
        ($stopped ? EvLoop::defaultLoop() : $loop)->invokePending();
        $job->stop();
    }
}

$loader = static function (string $name) use ($loop): void {
    if ($name === 'DeferredQueueWorker') {
        echo "reload reactor\n";
        $loop->__construct(data: 'reloaded');
        class_alias(RetryQueue::class, $name);
    } elseif ($name === 'DeferredRetrySchedule') {
        $policy = class_exists('DeferredQueueWorker', false) ? QueueSchedule::class : FallbackSchedule::class;
        class_alias($policy, $name);
    }
};
spl_autoload_register($loader);
echo "autoloaded job\n";
$job = $loop->periodic(0, 0, 'DeferredRetrySchedule::next', 'DeferredQueueWorker::dispatch', 'autoload');
spl_autoload_unregister($loader);
$job->feed(Ev::PERIODIC);
$loop->invokePending();
$job->stop();
--EXPECT--
loop factory
Use of "self" in callables is deprecated
rejected self
Use of "self" in callables is deprecated
Use of "parent" in callables is deprecated
rejected parent
Use of "self" in callables is deprecated
Use of "parent" in callables is deprecated
schedule retry
dispatch retry event=512
stopped factory
Use of "self" in callables is deprecated
rejected self
Use of "self" in callables is deprecated
Use of "parent" in callables is deprecated
rejected parent
Use of "self" in callables is deprecated
Use of "parent" in callables is deprecated
schedule retry
dispatch retry event=512
autoloaded job
reload reactor
schedule retry
dispatch autoload event=512
