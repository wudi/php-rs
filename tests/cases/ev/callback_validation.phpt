--TEST--
Ev validates callbacks before replacing retry handlers and periodic schedules
--EXTENSIONS--
ev
--FILE--
<?php
class QueueBase {}

class RetryQueue extends QueueBase {
    public static function retry(): void {
        echo "replacement ", static::class, "\n";
    }

    public function replace(EvTimer $job, string $case): void {
        $candidate = match ($case) {
            'self missing', 'missing with rebind' => ['self', 'missing'],
            'parent missing' => 'parent::missing',
            'static missing' => 'static::missing',
            'unrelated qualifier' => ['self', 'OtherQueue::retry'],
            'qualified string missing' => [self::class, 'RetryQueue::missing'],
            'qualified object missing' => [$this, 'RetryQueue::missing'],
            'throw with qualifier' => ['self', 'RetryQueue::retry'],
            default => 'self::retry',
        };
        $job->setCallback($candidate);
    }

    public static function reschedule(EvPeriodic $job, float $now): float {
        echo "replacement schedule\n";
        return $now + 90.0;
    }

    public function replaceSchedule(EvPeriodic $job): void {
        $job->set(30.0, 2.0, 'self::reschedule');
    }
}

class TenantRetryQueue extends RetryQueue {}
class OtherQueue {
    public static function retry(): void { echo "unrelated retry\n"; }
}

$loop = new EvLoop();
$worker = new TenantRetryQueue();
foreach ([
    'self missing', 'parent missing', 'static missing', 'unrelated qualifier',
    'qualified string missing', 'qualified object missing', 'throw',
    'throw with qualifier', 'valid with rebind', 'missing with rebind',
] as $case) {
    echo $case, "\n";
    $job = $loop->timer(0.0, 0.0, static function (): void {
        echo "original job\n";
    });
    set_error_handler(static function (int $severity, string $message) use ($case, $job): bool {
        echo $message, "\n";
        if (str_starts_with($case, 'throw')) {
            throw new RuntimeException('callback change rejected');
        }
        if (str_ends_with($case, 'with rebind')) {
            $job->setCallback(static function (): void {
                echo "job from error handler\n";
            });
        }
        return true;
    });
    try {
        $worker->replace($job, $case);
    } catch (RuntimeException $error) {
        echo 'caught ', $error->getMessage(), "\n";
    } finally {
        restore_error_handler();
    }
    $loop->run(Ev::RUN_NOWAIT);
}

$periodic = EvPeriodic::createStopped(0.0, 0.0, static function (EvPeriodic $job, float $now): float {
    echo "original schedule\n";
    return $now + 60.0;
}, static function (): void {});
$periodic->start();
set_error_handler(static function (int $severity, string $message): never {
    echo $message, "\n";
    throw new RuntimeException('schedule change rejected');
});
try {
    $worker->replaceSchedule($periodic);
} catch (RuntimeException $error) {
    echo 'caught ', $error->getMessage(), "\n";
} finally {
    restore_error_handler();
}
var_dump($periodic->is_active, $periodic->offset, $periodic->interval);
$periodic->stop();
$periodic->start();
$periodic->stop();
--EXPECT--
self missing
Use of "self" in callables is deprecated
original job
parent missing
Use of "parent" in callables is deprecated
original job
static missing
Use of "static" in callables is deprecated
original job
unrelated qualifier
Use of "self" in callables is deprecated
original job
qualified string missing
Callables of the form ["RetryQueue", "RetryQueue::missing"] are deprecated
original job
qualified object missing
Callables of the form ["TenantRetryQueue", "RetryQueue::missing"] are deprecated
original job
throw
Use of "self" in callables is deprecated
caught callback change rejected
original job
throw with qualifier
Use of "self" in callables is deprecated
caught callback change rejected
original job
valid with rebind
Use of "self" in callables is deprecated
replacement RetryQueue
missing with rebind
Use of "self" in callables is deprecated
job from error handler
original schedule
Use of "self" in callables is deprecated
caught schedule change rejected
bool(true)
float(30)
float(2)
original schedule
