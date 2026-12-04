--TEST--
Ev dispatches retry callbacks using the resolved class and preserves the handler on invalid rebinds
--EXTENSIONS--
ev
--FILE--
<?php
class RetryQueue {
    public static function flush(): void {
        echo 'flush ', static::class, "\n";
    }

    public function finish(): void {
        echo 'finish ', $this::class, "\n";
    }

    public static function reschedule(EvPeriodic $job, float $now): float {
        echo 'schedule ', static::class, "\n";
        return $now + 60.0;
    }

    public function tryReplacement(EvTimer $timer, bool $qualified): void {
        $timer->setCallback($qualified
            ? [self::class, OtherQueue::class . '::flush']
            : 'RegionalRetryQueue::finish');
    }
}

class TenantRetryQueue extends RetryQueue {
    public function register(EvLoop $loop, string $kind): EvTimer {
        $callback = match ($kind) {
            'self string' => 'self::flush',
            'self array' => ['self', 'flush'],
            'parent string' => 'parent::flush',
            'parent array' => ['parent', 'flush'],
            'static' => 'static::flush',
            'qualified object' => [$this, 'parent::flush'],
            'bound receiver' => 'parent::finish',
            'closure' => static::flush(...),
        };
        return $loop->timer(0.0, 0.0, $callback);
    }

    public function periodic(): EvPeriodic {
        return EvPeriodic::createStopped(
            0.0, 0.0, ['self', 'reschedule'], static function (): void {}
        );
    }
}

class RegionalRetryQueue extends TenantRetryQueue {}

class OtherQueue {
    public static function flush(): void {
        echo "unrelated handler\n";
    }
}

$loop = new EvLoop();
$worker = new RegionalRetryQueue();
foreach (['self string', 'self array', 'parent string', 'parent array', 'static', 'qualified object', 'bound receiver', 'closure'] as $kind) {
    echo $kind, "\n";
    $job = $worker->register($loop, $kind);
    $loop->run(Ev::RUN_NOWAIT);
}

$periodic = $worker->periodic();
$periodic->start();
$periodic->stop();

foreach ([false, true] as $qualified) {
    $job = $loop->timer(0.0, 0.0, static function (): void {
        echo "keep scheduled handler\n";
    });
    $worker->tryReplacement($job, $qualified);
    $loop->run(Ev::RUN_NOWAIT);
}
--EXPECTF--
self string

Deprecated: Use of "self" in callables is deprecated in %s on line %d
flush TenantRetryQueue
self array

Deprecated: Use of "self" in callables is deprecated in %s on line %d
flush TenantRetryQueue
parent string

Deprecated: Use of "parent" in callables is deprecated in %s on line %d
flush RetryQueue
parent array

Deprecated: Use of "parent" in callables is deprecated in %s on line %d
flush RetryQueue
static

Deprecated: Use of "static" in callables is deprecated in %s on line %d
flush RegionalRetryQueue
qualified object

Deprecated: Callables of the form ["RegionalRetryQueue", "parent::flush"] are deprecated in %s on line %d
flush TenantRetryQueue
bound receiver

Deprecated: Use of "parent" in callables is deprecated in %s on line %d
finish RegionalRetryQueue
closure
flush RegionalRetryQueue

Deprecated: Use of "self" in callables is deprecated in %s on line %d
schedule TenantRetryQueue
keep scheduled handler
keep scheduled handler
