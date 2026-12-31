#[cfg(feature = "ext-ev")]
#[test]
fn array_walk_properties() {
    super::Case::new("ev/array_walk_properties.php", r#"<?php
#[AllowDynamicProperties]
class QueueMonitor extends EvTimer {
    public int $visits = 2;
    public string $unused = 'ordinary';
    private string $role = 'timer';
}

$timer = new QueueMonitor(30, 2, static function (): void {}, [
    'attempt' => 1,
    'tags' => ['ready' => true],
]);
$timer->queue = 'pending';
$timer->trailer = 'keep';
unset($timer->priority);

array_walk($timer, static function (mixed &$value, string $key) use ($timer): void {
    echo str_replace("\0", '*', $key), ':', get_debug_type($value), "\n";
    if ($key === 'data') {
        $value['attempt'] = 9;
        unset($timer->unused);
    }
    if ($key === 'visits') {
        $value = 4;
    }
    if ($key === 'queue') {
        unset($timer->queue);
        $timer->completed = 'done';
    }
});
echo json_encode([$timer->data, $timer->visits, $timer->completed]), "\n";

$keys = [];
array_walk_recursive($timer, static function (mixed &$value, string $key) use (&$keys): void {
    $keys[] = str_replace("\0", '*', $key);
    if ($key === 'ready') {
        $value = false;
    }
});
echo implode(',', $keys), "\n";
var_dump($timer->data['tags']['ready']);

$shared = ['attempt' => 10];
$timer->data =& $shared;
array_walk($timer, static function (mixed &$value, string $key): void {
    if ($key === 'data') {
        $value['attempt'] = 11;
    }
});
var_dump($shared['attempt']);

$loop = new EvLoop(Ev::BACKEND_SELECT | Ev::FLAG_NOENV, ['attempt' => 20]);
array_walk_recursive($loop, static function (mixed &$value, string $key): void {
    if ($key === 'attempt') {
        $value = 21;
    }
});
var_dump($loop->data['attempt']);

$callback = static function (): void {};
$first = EvTimer::createStopped(1, 0, $callback, 1);
$second = EvTimer::createStopped(1, 0, $callback, 1);
(array) $first;
(array) $second;
try {
    array_walk($first, static function (mixed &$value, string $key) use ($first, $second): void {
        if ($key === 'data') {
            $value = 2;
            var_dump($first == $second);
            throw new RuntimeException('walk interrupted');
        }
    });
} catch (RuntimeException $error) {
    echo $error->getMessage(), "\n";
}
var_dump($first == $second);
?>
"#)
        .phpt(&[])
        .check(r#"is_active:bool
data:array
is_pending:bool
priority:int
repeat:float
remaining:float
visits:int
*QueueMonitor*role:string
queue:string
trailer:string
completed:string
[{"attempt":1,"tags":{"ready":true}},4,"done"]
is_active,attempt,ready,is_pending,priority,repeat,remaining,visits,*QueueMonitor*role,trailer,completed
bool(true)
int(11)
int(20)
bool(false)
walk interrupted
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn array_walk_reinsert() {
    super::Case::new("ev/array_walk_reinsert.php", r#"<?php
#[AllowDynamicProperties]
class QueueMonitor extends EvTimer {}

foreach (['current', 'next', 'last', 'nested'] as $case) {
    $timer = new QueueMonitor(30, 0, static function (): void {});
    $timer->first = 1;
    $timer->second = 2;
    $timer->third = 3;
    $changed = false;
    $seen = [];
    array_walk($timer, static function (mixed &$value, string $key) use ($timer, $case, &$changed, &$seen): void {
        if (in_array($key, ['first', 'second', 'third', 'fourth'], true)) {
            $seen[] = "$key=$value";
        }
        if ($changed || $key !== ($case === 'last' ? 'third' : 'first')) {
            return;
        }
        $changed = true;
        if ($case === 'nested') {
            $nestedChanged = false;
            $nested = [];
            array_walk($timer, static function (mixed &$value, string $key) use ($timer, &$nestedChanged, &$nested): void {
                if (in_array($key, ['first', 'second', 'third'], true)) {
                    $nested[] = "$key=$value";
                }
                if ($key === 'second' && !$nestedChanged) {
                    $nestedChanged = true;
                    unset($timer->second);
                    $timer->second = 9;
                }
            });
            echo 'inner walk: ', implode(',', $nested), "\n";
            return;
        }
        $target = $case === 'next' ? 'second' : $key;
        unset($timer->$target);
        $timer->$target = 9;
        $timer->fourth = 4;
    });
    echo $case, ': ', implode(',', $seen), "\n";
}
?>
"#)
        .phpt(&[])
        .check(r#"current: first=1,second=2,third=3,first=9,fourth=4
next: first=1,third=3,second=9,fourth=4
last: first=1,second=2,third=3,third=9,fourth=4
inner walk: first=1,second=2,third=3,second=9
nested: first=1,third=3,second=9
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn callback_binding_scope() {
    super::Case::new("ev/callback_binding_scope.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(r#"self string

Deprecated: Use of "self" in callables is deprecated in Standard input code on line 35
flush TenantRetryQueue
self array

Deprecated: Use of "self" in callables is deprecated in Standard input code on line 35
flush TenantRetryQueue
parent string

Deprecated: Use of "parent" in callables is deprecated in Standard input code on line 35
flush RetryQueue
parent array

Deprecated: Use of "parent" in callables is deprecated in Standard input code on line 35
flush RetryQueue
static

Deprecated: Use of "static" in callables is deprecated in Standard input code on line 35
flush RegionalRetryQueue
qualified object

Deprecated: Callables of the form ["RegionalRetryQueue", "parent::flush"] are deprecated in Standard input code on line 35
flush TenantRetryQueue
bound receiver

Deprecated: Use of "parent" in callables is deprecated in Standard input code on line 35
finish RegionalRetryQueue
closure
flush RegionalRetryQueue

Deprecated: Use of "self" in callables is deprecated in Standard input code on line 39
schedule TenantRetryQueue
keep scheduled handler
keep scheduled handler
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn callback_dispatch() {
    super::Case::new(
        "ev/callback_dispatch.php",
        r#"<?php
class JobRouter {
    public function __call(string $job, array $arguments): void {
        printf("instance %s argc=%d\n", $job, count($arguments));
    }

    public static function __callStatic(string $job, array $arguments): void {
        printf("static %s argc=%d\n", $job, count($arguments));
    }
}

$loop = new EvLoop();
$instance = $loop->timer(0, 0, [new JobRouter(), 'flushQueue']);
$loop->run();
$static = $loop->timer(0, 0, [JobRouter::class, 'flushAll']);
$loop->run();
?>
"#,
    )
    .phpt(&[])
    .check(b"instance flushQueue argc=0\nstatic flushAll argc=0\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn callback_rebinding_lifetime() {
    super::Case::new("ev/callback_rebinding_lifetime.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(r#"handler refs 4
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
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn callback_result_cleanup() {
    super::Case::new("ev/callback_result_cleanup.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(r#"first task
closing result

Warning: EvLoop::invokePending(): Stopping event loop because of uncaught exception in the callback in Standard input code on line 20

Warning: EvLoop::invokePending(): Stopping event loop because of uncaught exception in the callback in Standard input code on line 20
caught cleanup failed
bool(false)
second task
discarded schedule result while active=0
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn callback_validation() {
    super::Case::new("ev/callback_validation.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(r#"self missing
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
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn data_array_cleanup() {
    super::Case::new("ev/data_array_cleanup.php", r#"<?php
final class PacketCleanup {
    public WeakReference $owner;

    public function __construct(
        private string $label,
        private ?Closure $action = null,
    ) {}

    public function __destruct() {
        $owner = $this->owner->get();
        $data = $owner?->data;
        echo "dtor {$this->label}: isset=", (int) isset($owner->data),
            " empty=", (int) empty($owner->data),
            " type=", get_debug_type($data);
        if (is_array($data)) {
            echo " count=", count($data), " keys=", implode(',', array_keys($data));
            if (array_key_exists('packet', $data)) {
                echo " self=", (int) ($data['packet'] === $this);
            }
            if (array_key_exists('label', $data)) {
                echo " label=", $data['label'];
            }
            if (array_key_exists('meta', $data)) {
                echo " meta=", $data['meta']->x;
            }
            if (array_key_exists('nested', $data) && is_array($data['nested'])) {
                echo " nested_self=", (int) (($data['nested']['inner'] ?? null) === $this),
                    " nested_tail=", ($data['nested']['tail'] ?? 'none');
            }
        }
        echo "\n";
        if ($this->action !== null) {
            ($this->action)($owner, $this);
        }
    }
}

foreach (['loop', 'timer'] as $kind) {
    foreach ([true, false] as $replace) {
        $meta = (object) ['x' => 42];
        $cleanup = new PacketCleanup($kind . ($replace ? ' replace' : ' teardown'));
        $owner = $kind === 'loop'
            ? new EvLoop(data: ['packet' => $cleanup, 'label' => 'queued', 'meta' => $meta])
            : new EvTimer(60, 0, static function (): void {}, ['packet' => $cleanup, 'label' => 'queued', 'meta' => $meta]);
        $cleanup->owner = WeakReference::create($owner);
        unset($cleanup, $meta);
        if ($replace) {
            $owner->data = 'new';
            var_dump($owner->data);
        }
        unset($owner);
    }
}

$cleanup = new PacketCleanup('after-scalar');
$owner = new EvLoop(data: ['label' => 'first', 'packet' => $cleanup]);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup, $owner);

$cleanup = new PacketCleanup('nested');
$owner = new EvLoop(data: ['nested' => ['inner' => $cleanup, 'tail' => 'ok'], 'label' => 'outer']);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup, $owner);

$second = new PacketCleanup('after-reload');
$first = new PacketCleanup('reload', static function ($owner): void {
    $owner->__construct(data: 'reloaded');
});
$owner = new EvLoop(data: ['packet' => $first, 'next' => $second]);
$first->owner = WeakReference::create($owner);
$second->owner = WeakReference::create($owner);
unset($first, $second);
$owner->data = 'replaced';
var_dump($owner->data);
unset($owner);

$cleanup = new PacketCleanup('vars', static function ($owner, $self): void {
    $vars = get_object_vars($owner);
    $cast = (array) $owner;
    printf("vars=%d cast=%d\n", $vars['data']['packet'] === $self, $cast['data']['packet'] === $self);
});
$owner = new EvLoop(data: ['packet' => $cleanup, 'label' => 'queued']);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup);
$owner->data = 'next';
unset($owner);

$cleanup = new PacketCleanup('shared');
$shared = ['packet' => $cleanup, 'label' => 'kept'];
$owner = new EvLoop(data: $shared);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup);
$owner->data = 'replaced';
echo "after replace owner=", $owner->data, "\n";
unset($owner);
echo "after unset owner\n";
unset($shared);
echo "after unset shared\n";
?>
"#)
        .phpt(&[])
        .check(r#"dtor loop replace: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
string(3) "new"
dtor loop teardown: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
dtor timer replace: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
string(3) "new"
dtor timer teardown: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
dtor after-scalar: isset=1 empty=0 type=array count=2 keys=label,packet self=1 label=first
dtor nested: isset=1 empty=0 type=array count=2 keys=nested,label label=outer nested_self=1 nested_tail=ok
dtor reload: isset=1 empty=0 type=array count=2 keys=packet,next self=1
dtor after-reload: isset=1 empty=0 type=string
string(8) "reloaded"
dtor vars: isset=1 empty=0 type=array count=2 keys=packet,label self=1 label=queued
vars=1 cast=1
after replace owner=replaced
after unset owner
dtor shared: isset=0 empty=1 type=null
after unset shared
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn data_cleanup() {
    super::Case::new("ev/data_cleanup.php", r#"<?php
final class JobConfiguration {
    public WeakReference $owner;

    public function __construct(private string $label, private bool $replacing) {}

    public function __destruct() {
        $owner = $this->owner->get();
        printf("%s old=%d isset=%d empty=%d active=%s\n", $this->label,
            $owner?->data === $this, isset($owner->data), empty($owner->data),
            $owner instanceof EvTimer ? (string) (int) $owner->is_active : '-');
        if ($this->replacing) {
            printf("vars=%d cast=%d\n", get_object_vars($owner)['data'] === $this, ((array) $owner)['data'] === $this);
        }
    }
}

foreach (['loop', 'timer'] as $kind) {
    foreach ([true, false] as $replace) {
        $data = new JobConfiguration($kind . ($replace ? ' replace' : ' teardown'), $replace);
        $owner = $kind === 'loop'
            ? new EvLoop(data: $data)
            : new EvTimer(60, 0, static function (): void {}, $data);
        $data->owner = WeakReference::create($owner);
        unset($data);
        if ($replace) {
            $owner->data = 'new';
            var_dump($owner->data);
        }
        unset($owner);
    }
}

final class ReactorReload {
    public WeakReference $loop;

    public function __destruct() {
        $loop = $this->loop->get();
        var_dump($loop->data === $this);
        $loop->__construct(data: 'reloaded');
    }
}

$data = new ReactorReload();
$loop = new EvLoop(data: $data);
$data->loop = WeakReference::create($loop);
unset($data);
$loop->data = 'replaced';
var_dump($loop->data);
?>
"#)
        .phpt(&[])
        .check(r#"loop replace old=1 isset=1 empty=0 active=-
vars=1 cast=1
string(3) "new"
loop teardown old=1 isset=1 empty=0 active=-
timer replace old=1 isset=1 empty=0 active=1
vars=1 cast=1
string(3) "new"
timer teardown old=1 isset=1 empty=0 active=0
bool(true)
string(8) "reloaded"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn default_backend_and_signal_delivery() {
    super::Case::new("ev/default_backend_and_signal_delivery.php", r#"<?php
$previous = getenv('LIBEV_FLAGS');
putenv('LIBEV_FLAGS=' . Ev::BACKEND_SELECT);
$loop = EvLoop::defaultLoop();
$explicit = new EvLoop(Ev::BACKEND_POLL | Ev::FLAG_NOENV);
var_dump(Ev::backend() === Ev::BACKEND_SELECT, $explicit->backend() === Ev::BACKEND_POLL);
$required = Ev::BACKEND_SELECT | Ev::BACKEND_POLL;
var_dump((Ev::supportedBackends() & $required) === $required);
var_dump((Ev::recommendedBackends() & ~Ev::supportedBackends()) === 0,
    (Ev::embeddableBackends() & Ev::BACKEND_SELECT) === 0);
var_dump(Ev::depth(), Ev::iteration());
Ev::nowUpdate();
var_dump(Ev::now() > 0., Ev::time() > 0., Ev::verify(), $explicit->verify());
if ($previous === false) {
    putenv('LIBEV_FLAGS');
} else {
    putenv('LIBEV_FLAGS=' . $previous);
}

$received = [];
$onSignal = static function (EvSignal $watcher, int $events) use (&$received, $loop): void {
    $received[] = [$watcher->signum, $events === Ev::SIGNAL, $watcher->getLoop() === $loop, Ev::depth()];
    $watcher->stop();
};
$reload = EvSignal::createStopped(SIGUSR1, $onSignal);
$snapshot = EvSignal::createStopped(SIGUSR2, $onSignal);
$reload->start();
$snapshot->start();
Ev::feedSignal(SIGUSR1);
Ev::run(Ev::RUN_NOWAIT);
Ev::feedSignalEvent(SIGUSR2);
$loop->invokePending();
var_dump($received === [[SIGUSR1, true, true, 1], [SIGUSR2, true, true, 0]]);

$deliveries = [];
$onSharedSignal = static function (EvSignal $watcher, int $events) use (&$deliveries, $loop): void {
    $deliveries[] = [$watcher->data, $events === Ev::SIGNAL, $watcher->getLoop() === $loop];
    $watcher->stop();
};
$logging = $loop->signal(SIGUSR1, $onSharedSignal, 'logging');
$metrics = $loop->signal(SIGUSR1, $onSharedSignal, 'metrics');
Ev::feedSignalEvent(SIGUSR1);
var_dump($logging->is_pending, $metrics->is_pending);
$logging->stop();
var_dump($logging->is_pending, $metrics->is_pending);
$loop->invokePending();
var_dump($deliveries === [['metrics', true, true]]);
?>
"#)
        .phpt(&[])
        .check(r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(0)
int(0)
bool(true)
bool(true)
NULL
NULL
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_backpressure() {
    super::Case::new("ev/descriptor_backpressure.php", r#"<?php
[$local, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$socket = socket_import_stream($local);
if (!socket_set_option($socket, SOL_SOCKET, SO_SNDBUF, 4096)) {
    throw new RuntimeException('unable to set the socket send buffer');
}
stream_set_blocking($peer, false);
$payload = str_repeat('payload!', 1 << 17);

$watcher = new EvIo($local, Ev::WRITE, static function (EvIo $watcher, int $events) use ($peer, $payload): void {
    $watcher->stop();
    printf("writable event=%d\n", $events);
    $descriptor = $watcher->fd;
    stream_set_blocking($descriptor, false);

    $written = fwrite($descriptor, $payload);
    var_dump(is_int($written) && $written > 0 && $written < strlen($payload));
    var_dump(fwrite($descriptor, 'blocked'));
    $received = stream_get_contents($peer);
    var_dump($written === strlen($received));
    var_dump($received === substr($payload, 0, (int) $written));

    var_dump(fwrite($descriptor, 'ok'));
    echo stream_get_contents($peer), "\n";
    fclose($descriptor);
});
Ev::run(Ev::RUN_ONCE);
"#)
        .phpt(&[])
        .check(b"writable event=2\nbool(true)\nint(0)\nbool(true)\nbool(true)\nint(2)\nok\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_cast_reconstruction() {
    super::Case::new("ev/descriptor_cast_reconstruction.php", r#"<?php
class HandoffStream {
    public $context;
    public static EvIo $watcher;
    public static $temporary;
    public static $next;
    public static bool $rebuilt = false;

    public function stream_open($path, $mode, $options, &$openedPath): bool {
        return true;
    }

    public function stream_cast($mode) {
        if (!self::$rebuilt) {
            self::$rebuilt = true;
            echo "rebuild io\n";
            self::$watcher->__construct(self::$temporary, Ev::WRITE, static function (EvIo $io, int $events): void {
                echo 'io event=', $events, ' data=', $io->data, "\n";
                $io->stop();
            }, 'replacement');
            self::$watcher->stop();
        }
        return self::$next;
    }
}

[$first, $firstPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
[$temporary, $temporaryPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
[$next, $nextPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($first, Ev::READ, static function (): void {
    echo "original io\n";
});
HandoffStream::$watcher = $watcher;
HandoffStream::$temporary = $temporary;
HandoffStream::$next = $next;

stream_wrapper_register('evhandoff', HandoffStream::class);
$stream = fopen('evhandoff://next', 'r');
$watcher->set($stream, Ev::READ);
echo 'event mask=', $watcher->events & (Ev::READ | Ev::WRITE), "\n";
$watcher->start();
fwrite($nextPeer, 'ready');
Ev::run(Ev::RUN_NOWAIT);
$watcher->stop();

fclose($stream);
stream_wrapper_unregister('evhandoff');
foreach ([$first, $firstPeer, $temporary, $temporaryPeer, $next, $nextPeer] as $socket) {
    fclose($socket);
}
"#)
        .phpt(&[])
        .check(b"rebuild io\nevent mask=1\nio event=1 data=replacement\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_crypto_negotiation() {
    super::Case::new("ev/descriptor_crypto_negotiation.php", r#"<?php
[$owner, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($owner, Ev::READ, static function (): void {});
$view = $watcher->fd;
$closed = fopen('php://memory', 'w+');
fclose($closed);

set_error_handler(static function (int $level, string $message): bool {
    printf("%d %s\n", $level, $message);
    return true;
});
foreach ([
    static fn() => stream_socket_enable_crypto($view, true),
    static fn() => stream_socket_enable_crypto($view, false, null, 123),
    static fn() => stream_socket_enable_crypto($view, false, null, $closed),
] as $upgrade) {
    try {
        $upgrade();
    } catch (TypeError | ValueError $failure) {
        echo $failure->getMessage(), "\n";
    }
}

var_dump(stream_socket_enable_crypto($view, false, null, $view));
var_dump(stream_socket_enable_crypto($view, true, STREAM_CRYPTO_METHOD_TLS_CLIENT));
stream_context_set_option($view, 'ssl', 'crypto_method', STREAM_CRYPTO_METHOD_TLS_CLIENT);
var_dump(stream_socket_enable_crypto($view, true, null, $peer));

ini_set('html_errors', '1');
ini_set('docref_root', '/manual/');
ini_set('docref_ext', '.html');
var_dump(stream_socket_enable_crypto($view, false));
restore_error_handler();

stream_set_blocking($view, false);
fwrite($peer, 'plain');
var_dump(fread($view, 5));
fclose($view);
fclose($owner);
fclose($peer);
?>
"#)
        .phpt(&[])
        .check(r#"stream_socket_enable_crypto(): Argument #3 ($crypto_method) must be specified when enabling encryption
stream_socket_enable_crypto(): Argument #4 ($session_stream) must be of type resource or null, int given
stream_socket_enable_crypto(): Argument #4 ($session_stream) must be an open stream resource
2 stream_socket_enable_crypto(): This stream does not support SSL/crypto
bool(true)
2 stream_socket_enable_crypto(): This stream does not support SSL/crypto
bool(false)
2 stream_socket_enable_crypto(): This stream does not support SSL/crypto
bool(false)
2 stream_socket_enable_crypto() [<a href='/manual/streams.crypto.html'>streams.crypto.html</a>]: This stream does not support SSL/crypto
bool(true)
string(5) "plain"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_filter_controls() {
    super::Case::new(
        "ev/descriptor_filter_controls.php",
        r#"<?php
class JournalRecordFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(stream_is_local($stream), stream_isatty($stream));
            try {
                ftruncate($stream, -1);
            } catch (ValueError $error) {
                echo $error->getMessage(), "\n";
            }
            var_dump(ftruncate($stream, $bucket->datalen), ftell($stream));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class RequestHeaderFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(stream_get_meta_data($stream)['blocked']);
            var_dump(stream_set_timeout($stream, 0, 1000));
            var_dump(stream_set_blocking($stream, false));
            var_dump(stream_get_meta_data($stream)['blocked']);
            var_dump(ftruncate($stream, 0));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-record', JournalRecordFilter::class);
stream_filter_register('request-header', RequestHeaderFilter::class);

$journal = tmpfile();
fwrite($journal, "ready\npartial record");
rewind($journal);
$watcher = EvIo::createStopped($journal, Ev::READ, static function (): void {});
$stream = $watcher->fd;
stream_set_chunk_size($stream, 6);
stream_filter_append($stream, 'journal-record', STREAM_FILTER_READ);
var_dump(fread($stream, 6), ftell($stream));
var_dump(fstat($journal)['size']);
fclose($stream);
fclose($journal);

[$receiver, $sender] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$loop = new EvLoop();
$watcher = $loop->io($receiver, Ev::READ, static function (EvIo $watcher): void {
    $stream = $watcher->fd;
    stream_filter_append($stream, 'request-header', STREAM_FILTER_READ);
    var_dump(fread($stream, 4), fread($stream, 4), feof($stream));
    fclose($stream);
    $watcher->stop();
});
fwrite($sender, 'PING');
$loop->run(Ev::RUN_NOWAIT);
var_dump(stream_get_meta_data($receiver)['blocked']);
fclose($receiver);
fclose($sender);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"bool(false)
bool(false)
ftruncate(): Argument #2 ($size) must be greater than or equal to 0
bool(true)
int(0)
string(6) "ready
"
int(6)
int(6)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
string(4) "PING"
string(0) ""
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_filter_journal_archive() {
    super::Case::new("ev/descriptor_filter_journal_archive.php", r#"<?php
class JournalFlushObserver extends php_user_filter
{
    public static $destination;
    public static array $positions = [];

    public function filter($in, $out, &$consumed, $closing): int
    {
        if (!$closing && self::$destination !== null) {
            self::$positions[] = ftell(self::$destination);
        }
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class JournalArchiveFilter extends php_user_filter
{
    private bool $first = true;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            if ($this->first) {
                $this->first = false;
                $stream = $this->stream;
                $operation = $this->params;
                if ($operation === 'scan') {
                    var_dump(stream_context_get_options($stream));
                    var_dump(stream_context_set_option($stream, 'journal', 'source', 'worker'));
                    var_dump(stream_context_get_params($stream)['options']);
                    var_dump(fscanf($stream, '%d %s'));
                } else {
                    $rewindsDescriptor = PHP_OS_FAMILY === 'Linux' && $operation !== 'memory';
                    $expected = $rewindsDescriptor ? "start\n42 ready\n" : "42 ready\n";
                    if ($operation === 'path') {
                        $path = tempnam(sys_get_temp_dir(), 'ev-archive');
                        try {
                            $copied = file_put_contents($path, $stream);
                            $contents = file_get_contents($path);
                        } finally {
                            unlink($path);
                        }
                    } else {
                        $destination = $operation === 'memory' ? fopen('php://memory', 'w+') : tmpfile();
                        JournalFlushObserver::$destination = $destination;
                        var_dump(stream_copy_to_stream($stream, $destination, 0), ftell($stream));
                        if ($operation === 'stream') {
                            var_dump(JournalFlushObserver::$positions === []);
                        }
                        $copied = stream_copy_to_stream($stream, $destination);
                        JournalFlushObserver::$destination = null;
                        if ($operation === 'stream') {
                            $positions = PHP_OS_FAMILY === 'Linux' ? [0] : [];
                            var_dump(JournalFlushObserver::$positions === $positions);
                        }
                        rewind($destination);
                        $contents = stream_get_contents($destination);
                        fclose($destination);
                    }
                    var_dump($copied === strlen($expected), $contents === $expected);
                }
                $offset = PHP_OS_FAMILY === 'Linux' && in_array($operation, ['path', 'stream']) ? 15 : 9;
                var_dump(ftell($stream) === $offset);
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-archive', JournalArchiveFilter::class);
stream_filter_register('journal-flush-observer', JournalFlushObserver::class);
foreach (['scan', 'path', 'stream', 'memory'] as $operation) {
    echo $operation, "\n";
    $file = tmpfile();
    fwrite($file, "start\n42 ready\n");
    rewind($file);
    $watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
    $journal = $watcher->fd;
    stream_set_chunk_size($journal, 6);
    if ($operation === 'stream') {
        stream_filter_append($journal, 'journal-flush-observer', STREAM_FILTER_WRITE);
    }
    stream_filter_append($journal, 'journal-archive', STREAM_FILTER_READ, $operation);
    var_dump(fread($journal, 6));
    $offset = PHP_OS_FAMILY === 'Linux' && in_array($operation, ['path', 'stream']) ? 21 : 15;
    var_dump(ftell($journal) === $offset);
    fclose($journal);
    fclose($file);
}

echo "plain copy\n";
$file = tmpfile();
fwrite($file, 'abcdefgh');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$journal = $watcher->fd;
$archive = tmpfile();
fwrite($archive, 'abcde');
fseek($journal, 2);
fseek($archive, 1);
var_dump(stream_copy_to_stream($journal, $archive, 3), ftell($journal), ftell($archive));
rewind($archive);
var_dump(stream_get_contents($archive));
fclose($journal);
fclose($file);
fclose($archive);

echo "socket copy\n";
[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
stream_set_chunk_size($source, 2);
fwrite($peer, 'abcdef');
stream_socket_shutdown($peer, STREAM_SHUT_WR);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::WRITE, static function (): void {});
$journal = $watcher->fd;
var_dump(stream_copy_to_stream($source, $journal), ftell($journal));
rewind($file);
var_dump(stream_get_contents($file));
fclose($journal);
fclose($file);
fclose($source);
fclose($peer);
?>
"#)
        .phpt(&[])
        .check(r#"scan
array(0) {
}
bool(true)
array(1) {
  ["journal"]=>
  array(1) {
    ["source"]=>
    string(6) "worker"
  }
}
array(2) {
  [0]=>
  int(42)
  [1]=>
  string(5) "ready"
}
bool(true)
string(6) "start
"
bool(true)
path
bool(true)
bool(true)
bool(true)
string(6) "start
"
bool(true)
stream
int(0)
int(0)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
string(6) "start
"
bool(true)
memory
int(0)
int(0)
bool(true)
bool(true)
bool(true)
string(6) "start
"
bool(true)
plain copy
int(3)
int(5)
int(4)
string(5) "acdee"
socket copy
int(6)
int(6)
string(6) "abcdef"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_filter_read_reentry() {
    super::Case::new(
        "ev/descriptor_filter_read_reentry.php",
        r#"<?php
class JournalReplayFilter extends php_user_filter
{
    private bool $first = true;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(ftell($stream));
            if ($this->first) {
                $this->first = false;
                var_dump(
                    stream_set_chunk_size($stream, 6),
                    stream_set_read_buffer($stream, 0),
                    fseek($stream, 0, SEEK_SET)
                );
            } else {
                var_dump(rewind($stream));
            }
            var_dump(ftell($stream));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class JournalLookaheadFilter extends php_user_filter
{
    private bool $lookahead = true;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            echo "record ", $bucket->data, "\n";
            if ($this->lookahead) {
                $this->lookahead = false;
                $stream = $this->stream;
                var_dump(fread($stream, 2), ftell($stream));
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-replay', JournalReplayFilter::class);
stream_filter_register('journal-lookahead', JournalLookaheadFilter::class);

$file = tmpfile();
fwrite($file, 'abcdef');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$journal = $watcher->fd;
stream_filter_append($journal, 'journal-replay', STREAM_FILTER_READ);
var_dump(fread($journal, 4), ftell($journal));
var_dump(fread($journal, 4), ftell($journal));
fclose($journal);
fclose($file);

$file = tmpfile();
fwrite($file, 'abcdefghijkl');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$journal = $watcher->fd;
stream_set_chunk_size($journal, 4);
stream_filter_append($journal, 'journal-lookahead', STREAM_FILTER_READ);
var_dump(fread($journal, 4), ftell($journal));
var_dump(fread($journal, 4), ftell($journal));
fclose($journal);
fclose($file);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"int(0)
int(8192)
int(0)
int(0)
int(0)
string(4) "abcd"
int(4)
int(4)
bool(true)
int(0)
string(4) "efab"
int(4)
record abcd
record efgh
string(2) "ef"
int(2)
string(4) "ghab"
int(6)
record ijkl
string(4) "cdij"
int(10)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_filter_socket_cast() {
    super::Case::new(
        "ev/descriptor_filter_socket_cast.php",
        r#"<?php
class DescriptorSocketImportFilter extends php_user_filter
{
    public static ?EvIo $fileWatcher = null;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            set_error_handler(static function ($level, $message): bool {
                echo $message, "\n";
                return true;
            });
            try {
                var_dump(socket_import_stream($this->stream));
            } finally {
                restore_error_handler();
            }
            if (self::$fileWatcher !== null) {
                $rawView = self::$fileWatcher->fd;
                var_dump(ftell($rawView));
                fclose($rawView);
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('descriptor-socket-import', DescriptorSocketImportFilter::class);
[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($source, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_filter_append($view, 'descriptor-socket-import', STREAM_FILTER_READ);
fwrite($peer, 'PING');
var_dump(fread($view, 4));
fclose($view);
fclose($source);
fclose($peer);

$file = tmpfile();
fwrite($file, 'abcdefgh');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
DescriptorSocketImportFilter::$fileWatcher = $watcher;
$view = $watcher->fd;
stream_set_chunk_size($view, 4);
stream_filter_append($view, 'descriptor-socket-import', STREAM_FILTER_READ);
var_dump(fread($view, 4), ftell($view));
fclose($view);
fclose($file);

[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($source, Ev::WRITE, static function (): void {});
$view = $watcher->fd;
set_error_handler(static function ($level, $message): bool {
    echo $message, "\n";
    return true;
});
try {
    var_dump(stream_socket_sendto($view, 'data', 0, 'invalid'));
    var_dump(stream_socket_sendto($view, 'data'));
    stream_filter_append($view, 'string.toupper', STREAM_FILTER_WRITE);
    var_dump(stream_socket_sendto($view, 'data', STREAM_OOB));
    var_dump(stream_socket_sendto($view, 'data', 0, '127.0.0.1:9010'));
} finally {
    restore_error_handler();
}
stream_set_blocking($peer, false);
var_dump(fwrite($view, 'data'), fread($peer, 16));
fclose($view);
fclose($source);
fclose($peer);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"socket_import_stream(): Cannot cast a filtered stream on this system
bool(false)
string(4) "PING"
socket_import_stream(): Cannot cast a filtered stream on this system
bool(false)
int(0)
string(4) "abcd"
int(4)
stream_socket_sendto(): Failed to parse `invalid' into a valid network address
bool(false)
int(-1)
stream_socket_sendto(): Cannot write OOB data, or data to a targeted address on a filtered stream
int(-1)
stream_socket_sendto(): Cannot write OOB data, or data to a targeted address on a filtered stream
int(-1)
int(4)
string(4) "DATA"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_filter_write_reentry() {
    super::Case::new(
        "ev/descriptor_filter_write_reentry.php",
        r#"<?php
class JournalPassThrough extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class JournalAuditMarker extends php_user_filter
{
    private bool $marked = false;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            echo "filter ", $bucket->data, "\n";
            if (!$this->marked) {
                $this->marked = true;
                var_dump(fwrite($stream, 'N'), fflush($stream), ftell($stream));
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-pass-through', JournalPassThrough::class);
stream_filter_register('journal-audit-marker', JournalAuditMarker::class);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::WRITE, static function (): void {});
$journal = $watcher->fd;
stream_filter_append($journal, 'journal-pass-through', STREAM_FILTER_WRITE);
stream_filter_append($journal, 'journal-audit-marker', STREAM_FILTER_WRITE);
var_dump(fwrite($journal, 'abc'), ftell($journal), fflush($journal));
rewind($file);
var_dump(stream_get_contents($file));
fclose($journal);
fclose($file);

class JournalFlushStatus extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        $passedRecord = false;
        while ($bucket = stream_bucket_make_writeable($in)) {
            $passedRecord = true;
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return $passedRecord || $closing ? PSFS_PASS_ON : PSFS_ERR_FATAL;
    }
}

stream_filter_register('journal-flush-status', JournalFlushStatus::class);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::WRITE, static function (): void {});
$journal = $watcher->fd;
stream_filter_append($journal, 'journal-flush-status', STREAM_FILTER_WRITE);
var_dump(fwrite($journal, 'record'), fflush($journal), ftell($journal));
fclose($journal);
rewind($file);
var_dump(stream_get_contents($file));
fclose($file);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"filter abc
filter N
int(1)
bool(true)
int(1)
int(3)
int(4)
bool(true)
string(4) "Nabc"
int(6)
bool(true)
int(6)
string(6) "record"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-ev", feature = "ext-zlib"))]
#[test]
fn descriptor_gzip_fallback() {
    super::Case::new(
        "ev/descriptor_gzip_fallback.php",
        r#"<?php
final class CompressedInput {
    public $context;
    public static $gzip;
    public static $fallback;

    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_flush() { return true; }
    public function stream_cast($kind) {
        echo "cast=$kind\n";
        return $kind === STREAM_CAST_FOR_SELECT ? self::$gzip : self::$fallback;
    }
}

$path = tempnam(sys_get_temp_dir(), 'ev-gzip-');
$writer = gzopen($path, 'wb');
gzwrite($writer, 'compressed upload');
gzclose($writer);
$gzip = gzopen($path, 'rb');
[$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
CompressedInput::$gzip = $gzip;
CompressedInput::$fallback = $socket;
stream_wrapper_register('evcompressed', CompressedInput::class);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});

$wrapper = fopen('evcompressed://upload', 'r');
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (EvIo $watcher): void {
    $view = $watcher->fd;
    echo 'fallback read ', fread($view, 4), "\n";
    fclose($view);
    $watcher->stop();
});
$view = $watcher->fd;
$size = fstat($view)['size'];
fclose($view);
var_dump($size);
if ($size === 0) {
    fwrite($peer, 'ping');
    $watcher->start();
    Ev::run(Ev::RUN_NOWAIT);
    $watcher->stop();
}

$read = [$gzip];
$write = $except = null;
try {
    stream_select($read, $write, $except, 0);
} catch (ValueError $error) {
    echo $error->getMessage(), "\n";
}
echo 'gzip read ', gzread($gzip, 17), "\n";
restore_error_handler();
gzclose($gzip);
unlink($path);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"cast=3
EvIo::createStopped(): Cannot represent a stream of type ZLIB as a select()able descriptor
cast=0
cast=0
int(0)
fallback read ping
stream_select(): Cannot represent a stream of type ZLIB as a select()able descriptor
No stream arrays were passed
gzip read compressed upload
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[cfg(target_os = "macos")]
#[test]
fn descriptor_invalid_cast_probe() {
    super::Case::new(
        "ev/descriptor_invalid_cast_probe.php",
        r#"<?php
final class ProbeHandoff {
    public $context;
    public static $result;
    public static $fallback;

    public function stream_open($path, $mode, $options, &$opened): bool { return true; }
    public function stream_cast($kind): mixed {
        echo "cast $kind\n";
        return $kind === STREAM_CAST_FOR_SELECT ? self::$result : self::$fallback;
    }
}

stream_wrapper_register('evprobe', ProbeHandoff::class);
ProbeHandoff::$fallback = tmpfile();
$wrapper = fopen('evprobe://incoming', 'r');
$closed = tmpfile();
fclose($closed);
foreach ([true, $closed, stream_context_create()] as $bad) {
    ProbeHandoff::$result = $bad;
    try {
        EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
        echo "unexpected watcher result\n";
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"cast 3
EvIo::createStopped(): supplied argument is not a valid stream resource
cast 3
EvIo::createStopped(): supplied resource is not a valid stream resource
cast 3
EvIo::createStopped(): supplied resource is not a valid stream resource
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_invalid_cast_return() {
    super::Case::new("ev/descriptor_invalid_cast_return.php", r#"<?php
final class DescriptorHandoff {
    public $context;
    public static $fallback;
    public static $result;
    public static bool $failOnProbe;
    public static int $calls = 0;

    public function stream_open($path, $mode, $options, &$opened): bool { return true; }
    public function stream_flush(): bool { return true; }
    public function stream_cast($kind): mixed {
        $call = ++self::$calls;
        echo "cast $kind #$call\n";
        if ($kind !== STREAM_CAST_FOR_SELECT) {
            return self::$fallback;
        }
        return self::$failOnProbe || $call === 2 ? self::$result : self::$fallback;
    }
}

stream_wrapper_register('evhandoff', DescriptorHandoff::class);
[$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
DescriptorHandoff::$fallback = $socket;
$wrapper = fopen('evhandoff://incoming', 'r');
$callback = static function (): void {};
$closed = tmpfile();
fclose($closed);
$context = stream_context_create();

DescriptorHandoff::$failOnProbe = false;
foreach (['boolean' => true, 'closed' => $closed, 'context' => $context] as $label => $bad) {
    echo "$label\n";
    DescriptorHandoff::$result = $bad;
    DescriptorHandoff::$calls = 0;
    try {
        EvIo::createStopped($wrapper, Ev::READ, $callback);
        echo "unexpected watcher result\n";
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

echo "stream_select\n";
DescriptorHandoff::$failOnProbe = true;
DescriptorHandoff::$result = $context;
DescriptorHandoff::$calls = 0;
$read = [$wrapper];
$write = $except = null;
try {
    stream_select($read, $write, $except, 0);
} catch (ValueError $error) {
    echo $error->getMessage(), "\n", $error->getPrevious()->getMessage(), "\n";
}

echo "retry\n";
DescriptorHandoff::$result = $socket;
DescriptorHandoff::$calls = 0;
fwrite($peer, 'payload');
$read = ['incoming' => $wrapper];
$ready = stream_select($read, $write, $except, 0);
echo "ready=$ready key=", array_key_first($read), "\n";

DescriptorHandoff::$result = [];
DescriptorHandoff::$calls = 0;
$watcher = EvIo::createStopped($wrapper, Ev::READ, $callback);
$view = $watcher->fd;
echo fread($view, 7), "\n";
?>
"#)
        .phpt(&["display_errors=1", "log_errors=0"])
        .check(r#"boolean
cast 3 #1
cast 3 #2

Warning: EvIo::createStopped(): DescriptorHandoff::stream_cast must return a stream resource in Standard input code on line 36

Warning: EvIo::createStopped(): Cannot represent a stream of type user-space as a select()able descriptor in Standard input code on line 36
EvIo::createStopped(): supplied argument is not a valid stream resource
closed
cast 3 #1
cast 3 #2

Warning: EvIo::createStopped(): DescriptorHandoff::stream_cast must return a stream resource in Standard input code on line 36

Warning: EvIo::createStopped(): Cannot represent a stream of type user-space as a select()able descriptor in Standard input code on line 36
EvIo::createStopped(): supplied resource is not a valid stream resource
context
cast 3 #1
cast 3 #2

Warning: EvIo::createStopped(): DescriptorHandoff::stream_cast must return a stream resource in Standard input code on line 36

Warning: EvIo::createStopped(): Cannot represent a stream of type user-space as a select()able descriptor in Standard input code on line 36
EvIo::createStopped(): supplied resource is not a valid stream resource
stream_select
cast 3 #1

Warning: stream_select(): DescriptorHandoff::stream_cast must return a stream resource in Standard input code on line 50

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in Standard input code on line 50
No stream arrays were passed
stream_select(): supplied resource is not a valid stream resource
retry
cast 3 #1
cast 3 #2
ready=1 key=incoming
cast 3 #1
cast 0 #2
cast 0 #3
payload
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_nonseekable() {
    super::Case::new("ev/descriptor_nonseekable.php", r#"<?php
[$reader, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$loop = new EvLoop();
$watcher = $loop->io($reader, Ev::READ, static function (EvIo $watcher, int $events) use ($peer): void {
    echo "event=$events\n";
    $view = $watcher->fd;
    stream_set_blocking($view, false);
    set_error_handler(static function (int $level, string $message) use ($view): bool {
        printf("%s (seekable=%d)\n", $message, stream_get_meta_data($view)['seekable']);
        return true;
    });
    var_dump(stream_get_meta_data($view)['seekable'], ftell($view));
    var_dump(fgets($view, 5), ftell($view));
    var_dump(rewind($view), fseek($view, -1, SEEK_CUR), ftell($view));
    $dest = fopen('php://memory', 'w+');
    var_dump(stream_get_contents($view, 1, 0), stream_copy_to_stream($view, $dest, 1, 1));
    fclose($dest);
    var_dump(fseek($view, 1, SEEK_CUR), fgets($view));

    fwrite($peer, "xxnext\n");
    var_dump(stream_get_contents($view, 5, ftell($view) + 2), stream_get_meta_data($view)['seekable']);
    fwrite($peer, "xxok\n");
    var_dump(fseek($view, 2, SEEK_CUR), fgets($view));
    restore_error_handler();
    fclose($view);
    $watcher->stop();
});
fwrite($peer, "HEAD:body\n");
$loop->run(Ev::RUN_NOWAIT);
fclose($reader);
fclose($peer);
?>
"#)
        .phpt(&[])
        .check(r#"event=1
bool(false)
bool(false)
string(4) "HEAD"
int(3)
rewind(): Stream does not support seeking (seekable=0)
fseek(): Stream does not support seeking (seekable=0)
bool(false)
int(-1)
int(3)
stream_get_contents(): Stream does not support seeking (seekable=0)
stream_get_contents(): Failed to seek to position 0 in the stream (seekable=0)
stream_copy_to_stream(): Stream does not support seeking (seekable=0)
stream_copy_to_stream(): Failed to seek to position 1 in the stream (seekable=0)
bool(false)
bool(false)
int(0)
string(5) "body
"
string(5) "next
"
bool(false)
int(0)
string(3) "ok
"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_operation_validation() {
    super::Case::new("ev/descriptor_operation_validation.php", r#"<?php
class PeerAddress
{
    public string $address = 'last packet';
}

class PreviousPacket
{
    public function __construct(private $socket) {}

    public function __destruct()
    {
        echo "released ", stream_get_meta_data($this->socket)['stream_type'], "\n";
    }
}

[$owner, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($owner, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_set_blocking($view, false);
$remote = new PreviousPacket($view);
try {
    stream_socket_recvfrom($view, 0, STREAM_PEEK, $remote);
} catch (ValueError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($remote);

$remote = 'last packet';
var_dump(stream_socket_recvfrom($view, 1, 0, $remote), $remote);
$packet = new PeerAddress();
try {
    stream_socket_recvfrom($view, 0, 0, $packet->address);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($packet->address);

fclose($view);
$remote = 'last packet';
try {
    stream_socket_recvfrom($view, 0, 0, $remote);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($remote);
try {
    stream_socket_accept($view, NAN);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
fwrite($peer, 'OK');
var_dump(fread($owner, 2));
fclose($owner);
fclose($peer);

$receiver = stream_socket_server('udp://127.0.0.1:0', $errno, $error, STREAM_SERVER_BIND);
$sender = stream_socket_server('udp://127.0.0.1:0', $errno, $error, STREAM_SERVER_BIND);
$receiverAddress = stream_socket_get_name($receiver, false);
$senderAddress = stream_socket_get_name($sender, false);
stream_set_blocking($receiver, false);
$loop = new EvLoop();
$watcher = $loop->io($receiver, Ev::READ, static function (EvIo $watcher) use ($receiver, $senderAddress): void {
    var_dump(stream_socket_recvfrom($receiver, 1, STREAM_PEEK, $peeked), $peeked === $senderAddress);
    $packet = new PeerAddress();
    try {
        stream_socket_recvfrom($receiver, 2, 0, $packet->address);
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
    var_dump($packet->address === $senderAddress);
    var_dump(stream_socket_recvfrom($receiver, 2, 0, $confirmed), $confirmed === $senderAddress);
    $watcher->stop();
});
stream_socket_sendto($sender, 'ab', 0, $receiverAddress);
stream_socket_sendto($sender, 'cd', 0, $receiverAddress);
$loop->run(Ev::RUN_ONCE);
fclose($receiver);
fclose($sender);

$file = tmpfile();
fwrite($file, 'abcdef');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
$destination = fopen('php://memory', 'w+');
fclose($destination);
try {
    stream_copy_to_stream($view, $destination, 2, 3);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump(ftell($view), fread($view, 2));
$destination = tmpfile();
var_dump(stream_copy_to_stream($view, $destination, 2, 3));
rewind($destination);
var_dump(stream_get_contents($destination));
fclose($destination);
fclose($view);
fclose($file);
?>
"#)
        .phpt(&[])
        .check(r#"released STDIO
stream_socket_recvfrom(): Argument #2 ($length) must be greater than 0
NULL
bool(false)
NULL
Cannot assign null to reference held by property PeerAddress::$address of type string
string(11) "last packet"
stream_socket_recvfrom(): Argument #1 ($socket) must be an open stream resource
string(11) "last packet"
stream_socket_accept(): Argument #1 ($socket) must be an open stream resource
string(2) "OK"
string(1) "a"
bool(true)
Cannot assign null to reference held by property PeerAddress::$address of type string
bool(true)
string(2) "cd"
bool(true)
stream_copy_to_stream(): Argument #2 ($to) must be an open stream resource
int(0)
string(2) "ab"
int(2)
string(2) "de"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_read_filter_queries() {
    super::Case::new(
        "ev/descriptor_read_filter_queries.php",
        r#"<?php
class InspectEventStream extends php_user_filter
{
    public static $log;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(stream_get_meta_data($stream));
            $stat = fstat($stream);
            if (self::$log !== null) {
                var_dump(($stat['mode'] & 0170000) === 0100000, $stat['size']);
                ftruncate(self::$log, $stat['size'] + 4);
                var_dump(fstat($stream)['size']);
            } else {
                var_dump(($stat['mode'] & 0170000) === 0140000);
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('inspect-event-stream', InspectEventStream::class);
$log = tmpfile();
InspectEventStream::$log = $log;
fwrite($log, 'event-data');
rewind($log);
$watcher = EvIo::createStopped($log, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_filter_append($view, 'inspect-event-stream', STREAM_FILTER_READ);
var_dump(fread($view, 5), fstat($log)['size']);
fclose($view);
InspectEventStream::$log = null;
fclose($log);

[$receiver, $sender] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$loop = new EvLoop();
$watcher = $loop->io($receiver, Ev::READ, static function (EvIo $watcher, int $events): void {
    var_dump($events === Ev::READ);
    $stream = $watcher->fd;
    stream_set_blocking($stream, false);
    stream_filter_append($stream, 'inspect-event-stream', STREAM_FILTER_READ);
    var_dump(fread($stream, 5));
    fclose($stream);
    $watcher->stop();
});
fwrite($sender, 'ready');
$loop->run(Ev::RUN_NOWAIT);
fclose($receiver);
fclose($sender);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"array(7) {
  ["timed_out"]=>
  bool(false)
  ["blocked"]=>
  bool(true)
  ["eof"]=>
  bool(false)
  ["stream_type"]=>
  string(5) "STDIO"
  ["mode"]=>
  string(1) "r"
  ["unread_bytes"]=>
  int(0)
  ["seekable"]=>
  bool(true)
}
bool(true)
int(10)
int(14)
string(5) "event"
int(14)
bool(true)
array(7) {
  ["timed_out"]=>
  bool(false)
  ["blocked"]=>
  bool(false)
  ["eof"]=>
  bool(false)
  ["stream_type"]=>
  string(5) "STDIO"
  ["mode"]=>
  string(1) "r"
  ["unread_bytes"]=>
  int(0)
  ["seekable"]=>
  bool(false)
}
bool(true)
string(5) "ready"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_recovery() {
    super::Case::new(
        "ev/descriptor_recovery.php",
        r#"<?php
[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$io = EvIo::createStopped($reader, Ev::READ, static function (EvIo $io) use ($reader): void {
    echo 'received ', fread($reader, 4), "\n";
    $io->stop();
});
$io->feed(Ev::CUSTOM);
try {
    $io->set(fopen('php://temp', 'r+'), Ev::WRITE);
} catch (Exception $error) {
    echo $error->getMessage(), "\n";
}
var_dump($io->fd, $io->events, $io->is_active, $io->is_pending, $io->clear());
$io->set($reader, Ev::READ);
$io->start();
fwrite($writer, 'ping');
Ev::run(Ev::RUN_NOWAIT);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"Cannot fetch file descriptor from memory based stream
NULL
int(130)
bool(false)
bool(true)
int(16777216)
received ping
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_socket_aliases() {
    super::Case::new(
        "ev/descriptor_socket_aliases.php",
        r#"<?php
function reportModes(string $label, $stream, $first, $second): void {
    printf("%s stream=%d first=%d second=%d\n", $label,
        stream_get_meta_data($stream)['blocked'],
        stream_get_meta_data($first)['blocked'],
        stream_get_meta_data($second)['blocked']);
}

$read = static function (EvIo $watcher, int $events): void {
    $watcher->stop();
    $view = $watcher->fd;
    printf("read event=%d data=%s\n", $events, fread($view, 5));
    fclose($view);
};

[$stream, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$socket = socket_import_stream($stream);
$viaStream = EvIo::createStopped($stream, Ev::READ, $read);
$viaSocket = EvIo::createStopped($socket, Ev::READ, $read);
unset($socket);
$fromStream = $viaStream->fd;
$fromSocket = $viaSocket->fd;
stream_set_blocking($fromStream, false);
reportModes('imported', $stream, $fromStream, $fromSocket);
stream_set_blocking($fromSocket, true);
reportModes('imported', $stream, $fromStream, $fromSocket);

fwrite($peer, 'hello');
$viaSocket->start();
Ev::run(Ev::RUN_NOWAIT);
fclose($fromStream);
fclose($fromSocket);
fclose($stream);
fclose($peer);

socket_create_pair(AF_UNIX, SOCK_STREAM, 0, $pair);
[$socket, $peer] = $pair;
unset($pair);
$beforeExport = EvIo::createStopped($socket, Ev::READ, $read);
$first = $beforeExport->fd;
stream_set_blocking($first, false);
$stream = socket_export_stream($socket);
$afterExport = EvIo::createStopped($stream, Ev::READ, $read);
$second = $afterExport->fd;
reportModes('exported', $stream, $first, $second);
socket_set_block($socket);
reportModes('socket reset', $stream, $first, $second);
unset($socket);
stream_set_blocking($first, false);
reportModes('released', $stream, $first, $second);
stream_set_blocking($second, true);
reportModes('released', $stream, $first, $second);

socket_write($peer, 'world');
$beforeExport->start();
Ev::run(Ev::RUN_NOWAIT);
fclose($first);
fclose($second);
fclose($stream);
socket_close($peer);
"#,
    )
    .phpt(&[])
    .check(
        r#"imported stream=1 first=0 second=0
imported stream=1 first=1 second=1
read event=1 data=hello
exported stream=1 first=0 second=0
socket reset stream=1 first=1 second=1
released stream=1 first=0 second=0
released stream=1 first=1 second=1
read event=1 data=world
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_stream() {
    super::Case::new("ev/descriptor_stream.php", r#"<?php
[$side, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
$watcher = EvIo::createStopped($side, Ev::READ, static function () {});
$view = $watcher->fd;
$meta = stream_get_meta_data($view);
var_dump($meta['stream_type'], $meta['blocked'], $meta['seekable']);
var_dump(stream_set_blocking($view, false), stream_get_meta_data($view)['blocked'], stream_get_meta_data($side)['blocked']);
var_dump(fwrite($view, 'hello'), fread($peer, 5));
fclose($view);
var_dump(fwrite($side, 'ok'), fread($peer, 2));
$view = $watcher->fd;
fclose($side);
var_dump(is_resource($view), @fwrite($view, '?'));
fclose($view);
fclose($peer);

$file = tmpfile();
fwrite($file, 'data');
$fileWatcher = EvIo::createStopped($file, Ev::READ, static function () {});
$fileView = $fileWatcher->fd;
var_dump(ftell($fileView), fstat($fileView)['size'], flock($fileView, LOCK_EX | LOCK_NB));
var_dump(fseek($fileView, 0), fread($fileView, 4), fsync($fileView));
flock($fileView, LOCK_UN);
fclose($fileView);
fclose($file);
?>
"#)
        .phpt(&[])
        .check(r#"string(5) "STDIO"
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
int(5)
string(5) "hello"
int(2)
string(2) "ok"
bool(true)
bool(false)
int(4)
int(4)
bool(true)
int(0)
string(4) "data"
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_sync() {
    super::Case::new(
        "ev/descriptor_sync.php",
        r#"<?php
$callback = static function (): void {};

$file = tmpfile();
fwrite($file, "record\n");
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, $callback);
$view = $watcher->fd;
var_dump(fread($view, 1), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(fsync($view), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(stream_set_write_buffer($view, 0), fread($view, 2), fwrite($view, 'X'), fdatasync($view));
fclose($view);
rewind($file);
var_dump(fgets($file));
fclose($file);

[$reader, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($reader, Ev::READ, $callback);
$view = $watcher->fd;
stream_set_blocking($view, false);
stream_set_blocking($peer, false);
fwrite($peer, 'queue');
var_dump(fread($view, 1));
set_error_handler(static function (int $level, string $message) use ($view): bool {
    printf("%s (unread=%d)\n", $message, stream_get_meta_data($view)['unread_bytes']);
    return true;
});
var_dump(fsync($view), fdatasync($view));
restore_error_handler();
var_dump(fread($view, 4), fwrite($view, 'X'), fread($peer, 1));
fclose($view);
var_dump(fwrite($reader, 'ok'), fread($peer, 2));
$view = $watcher->fd;
fdatasync($view);
fclose($reader);
var_dump(fread($peer, 1), feof($peer));
fclose($view);
fclose($peer);

$log = tmpfile();
$watcher = EvIo::createStopped($log, Ev::READ, $callback);
$view = $watcher->fd;
$filter = stream_filter_append($view, 'string.toupper', STREAM_FILTER_WRITE);
var_dump(fwrite($view, 'one'), fsync($view), fwrite($view, 'two'));
stream_filter_remove($filter);
var_dump(fdatasync($view), fwrite($view, '.'));
fclose($view);
rewind($log);
var_dump(stream_get_contents($log));
fclose($log);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"string(1) "r"
int(1)
int(7)
int(6)
bool(true)
int(1)
int(1)
int(0)
int(0)
string(2) "ec"
int(0)
bool(true)
string(7) "record
"
string(1) "q"
fsync(): 4 bytes of buffered data lost during stream conversion! (unread=4)
fdatasync(): 4 bytes of buffered data lost during stream conversion! (unread=4)
bool(false)
bool(false)
string(4) "ueue"
int(0)
string(0) ""
int(2)
string(2) "ok"
string(0) ""
bool(true)
int(3)
bool(true)
int(3)
bool(true)
int(1)
string(7) "ONETWO."
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn descriptor_sync_offset() {
    super::Case::new(
        "ev/descriptor_sync_offset.php",
        r#"<?php
$file = tmpfile();
$block = fstat($file)['blksize'];
if (PHP_OS_FAMILY === 'Linux') {
    $block = min(8192, $block);
}
fwrite($file, str_repeat('abcdefgh', $block));
fseek($file, 123);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_set_chunk_size($view, 32);
var_dump(fsync($view), fread($view, 2), ftell($view), ftell($watcher->fd) === 123 + $block);

var_dump(fseek($view, 104), fread($view, 2), ftell($view));
var_dump(ftell($watcher->fd) === $block);
var_dump(stream_set_read_buffer($view, 0),
    fread($view, 32) === substr(str_repeat('abcdefgh', 5), 2, 32),
    ftell($view), stream_get_meta_data($view)['unread_bytes']);
fclose($view);
var_dump(ftell($watcher->fd) === $block, fseek($file, 0), fread($file, 2));
fclose($file);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"bool(true)
string(2) "de"
int(125)
bool(true)
int(0)
string(2) "ab"
int(106)
bool(true)
int(0)
bool(true)
int(138)
int(0)
bool(true)
int(0)
string(2) "ab"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[cfg(target_os = "linux")]
#[test]
fn descriptor_sync_read_filter() {
    super::Case::new("ev/descriptor_sync_read_filter.php", r#"<?php
class AuditLogFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            printf("filter at=%d eof=%d length=%d\n",
                ftell($this->stream), feof($this->stream), $bucket->datalen);
            $meta = stream_get_meta_data($this->stream);
            printf("stream=%s mode=%s unread=%d size=%d\n",
                $meta['stream_type'], $meta['mode'], $meta['unread_bytes'], fstat($this->stream)['size']);
            $consumed += $bucket->datalen;
            $bucket->data = strtoupper($bucket->data);
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('ev-audit-log', AuditLogFilter::class);
$file = tmpfile();
fwrite($file, str_repeat('abcdefgh', 3000));
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
$filter = stream_filter_append($view, 'ev-audit-log', STREAM_FILTER_READ);
fseek($view, 8100);

var_dump(fsync($view), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(fread($view, 2), ftell($view), ftell($watcher->fd));
var_dump(fseek($view, 0, SEEK_CUR), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(fread($view, 2), ftell($view), ftell($watcher->fd));
var_dump(fdatasync($view), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);

stream_filter_remove($filter);
fclose($view);
var_dump(fseek($file, 0), fread($file, 2));
fclose($file);
?>
"#)
        .phpt(&[])
        .check(r#"filter at=0 eof=0 length=8192
stream=STDIO mode=r unread=0 size=24000
bool(true)
int(8100)
int(8192)
int(92)
string(2) "EF"
int(8102)
int(8192)
int(0)
int(8102)
int(8102)
int(0)
filter at=8102 eof=0 length=8192
stream=STDIO mode=r unread=0 size=24000
string(2) "GH"
int(8104)
int(16294)
bool(true)
int(8104)
int(8104)
int(0)
int(0)
string(2) "ab"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[cfg(target_os = "linux")]
#[test]
fn descriptor_sync_write_only() {
    super::Case::new("ev/descriptor_sync_write_only.php", r#"<?php
$path = tempnam(sys_get_temp_dir(), 'ev-sync-log');
$file = fopen($path, 'wb');
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
fwrite($view, str_repeat('a', 8193));
stream_set_chunk_size($view, 13);
set_error_handler(static function (int $level, string $message) use ($watcher, $view): bool {
    printf("%d %s (logical=%d shared=%d)\n", $level, $message, ftell($view), ftell($watcher->fd));
    return true;
});
var_dump(fsync($view), ftell($view), fdatasync($view), fwrite($view, 'Z'));
restore_error_handler();
fclose($view);

$view = $watcher->fd;
stream_set_chunk_size($view, 13);
stream_set_read_buffer($view, 0);
set_error_handler(static function (int $level, string $message): bool {
    echo "$level $message\n";
    return true;
});
var_dump(fdatasync($view), ftell($view));
restore_error_handler();
fclose($view);
fclose($file);
var_dump(substr(file_get_contents($path), -2));
unlink($path);
?>
"#)
        .phpt(&[])
        .check(r#"8 fsync(): Read of 13 bytes failed with errno=9 Bad file descriptor (logical=8192 shared=8192)
bool(true)
int(8193)
bool(true)
int(1)
8 fdatasync(): Read of 2 bytes failed with errno=9 Bad file descriptor
bool(true)
int(8194)
string(2) "aZ"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_temp_cast() {
    super::Case::new(
        "ev/descriptor_temp_cast.php",
        r#"<?php
final class UploadStorage {
    public $context;
    public static $select;
    public static $file;

    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_flush() { return true; }
    public function stream_cast($kind) {
        echo "cast=$kind\n";
        return $kind === STREAM_CAST_FOR_SELECT ? self::$select : self::$file;
    }
}

function readUpload($select, $file): void {
    UploadStorage::$select = $select;
    UploadStorage::$file = $file;
    $wrapper = fopen('evupload://source', 'r');
    $watcher = EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
    $view = $watcher->fd;
    printf("file=%d read=%s\n", (fstat($view)['mode'] & 0170000) === 0100000, fread($view, 7));
    fclose($view);
    fclose($wrapper);
}

stream_wrapper_register('evupload', UploadStorage::class);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});
[$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$spilled = fopen('php://temp/maxmemory:1', 'w+');
fwrite($spilled, 'payload');
rewind($spilled);
fwrite($peer, 'backup!');
readUpload($spilled, $socket);

rewind($spilled);
readUpload(false, $spilled);

$memory = fopen('php://temp', 'w+');
fwrite($memory, 'payload');
rewind($memory);
fwrite($peer, 'backup!');
readUpload($memory, $socket);
restore_error_handler();
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"cast=3
cast=3
file=1 read=payload
cast=3
cast=0
cast=0
file=1 read=payload
cast=3
EvIo::createStopped(): Cannot represent a stream of type TEMP as a select()able descriptor
cast=0
cast=0
file=0 read=backup!
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-ev", feature = "ext-openssl"))]
#[test]
fn descriptor_tls_cast() {
    super::Case::new("ev/descriptor_tls_cast.php", r#"<?php
final class TlsUpload {
    public $context;
    public static $tls;
    public static $probe;
    public static bool $select = false;
    public static int $fdCasts = 0;

    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_flush() { return true; }
    public function stream_cast($kind) {
        echo "cast=$kind\n";
        if ($kind === STREAM_CAST_FOR_SELECT) {
            return self::$select ? self::$tls : false;
        }
        return self::$fdCasts++ === 0 ? self::$probe : self::$tls;
    }
}

$server = <<<'PHP'
$ctx = stream_context_create(['ssl' => ['local_cert' => $argv[1], 'local_pk' => $argv[2]]]);
$listener = stream_socket_server('tls://127.0.0.1:0', $errno, $error, STREAM_SERVER_BIND | STREAM_SERVER_LISTEN, $ctx);
echo stream_socket_get_name($listener, false), "\n";
flush();
$client = stream_socket_accept($listener, 3);
if (!$client) { exit(2); }
stream_set_timeout($client, 3);
if (fread($client, 4) !== 'ping') { exit(3); }
fwrite($client, 'pong');
foreach (['ABCDEF', 'GHIJKL', 'MNOPQR'] as $record) {
    if (fread($client, 4) !== 'more') { exit(4); }
    fwrite($client, $record);
}
if (fread($client, 4) !== 'done') { exit(5); }
fclose($client);
PHP;

$fixtures = __DIR__ . '/../network/fixtures';
$process = proc_open([PHP_BINARY, '-n', '-r', $server, $fixtures . '/cert.pem', $fixtures . '/key.pem'],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
$address = trim(fgets($pipes[1]));
$context = stream_context_create(['ssl' => ['verify_peer' => false, 'verify_peer_name' => false]]);
$tls = stream_socket_client('tls://' . $address, $errno, $error, 3, STREAM_CLIENT_CONNECT, $context);
stream_set_timeout($tls, 3);
[$plain, $plainPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
TlsUpload::$probe = $plain;
TlsUpload::$tls = $tls;
stream_wrapper_register('evtlsupload', TlsUpload::class);
$wrapper = fopen('evtlsupload://incoming', 'r');
set_error_handler(static function (int $level, string $message): bool { echo $message, "\n"; return true; });

var_dump(EvIo::createStopped($wrapper, Ev::READ, static function (): void {}));
TlsUpload::$select = true;
$deadline = new EvTimer(3, 0, static function (): void {
    echo "deadline expired\n";
    Ev::stop();
});
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (EvIo $watcher) use ($tls, $deadline): void {
    echo 'TLS read ', fread($tls, 4), "\n";
    $watcher->stop();
    $deadline->stop();
});
fwrite($tls, 'ping');
$watcher->start();
Ev::run();

// A one-byte read leaves the rest of the TLS record in OpenSSL. The peer
// stays connected and sends nothing else until it gets the acknowledgement.
stream_set_chunk_size($tls, 1);
fwrite($tls, 'more');
echo 'first=', fread($tls, 1), ' buffered=', stream_get_meta_data($tls)['unread_bytes'], "\n";
$direct = EvIo::createStopped($tls, Ev::READ, static function (): void {});
echo 'direct buffered=', stream_get_meta_data($tls)['unread_bytes'], ' read=', stream_get_contents($tls, 5), "\n";

fwrite($tls, 'more');
echo 'select start=', fread($tls, 1), ' buffered=', stream_get_meta_data($tls)['unread_bytes'], "\n";
$read = ['tls' => $tls];
$write = $except = [];
echo 'select=', stream_select($read, $write, $except, 0),
    ' key=', array_key_first($read), ' buffered=', stream_get_meta_data($tls)['unread_bytes'],
    ' read=', stream_get_contents($tls, 5), "\n";

fwrite($tls, 'more');
echo 'wrapped start=', fread($tls, 1), ' buffered=', stream_get_meta_data($tls)['unread_bytes'], "\n";
$wrapped = EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
echo 'wrapped buffered=', stream_get_meta_data($tls)['unread_bytes'], ' read=', stream_get_contents($tls, 5), "\n";
fwrite($tls, 'done');
restore_error_handler();
fclose($tls);
echo stream_get_contents($pipes[2]);
fclose($pipes[1]);
fclose($pipes[2]);
var_dump(proc_close($process));
?>
"#)
        .with_script()
        .phpt(&[])
        .fixture("network/fixtures/cert.pem", include_bytes!("../../../../tests/cases/network/fixtures/cert.pem"))
        .fixture("network/fixtures/key.pem", include_bytes!("../../../../tests/cases/network/fixtures/key.pem"))
        .check(r#"cast=3
cast=0
cast=0
EvIo::createStopped(): Cannot represent a stream of type tcp_socket/ssl as a File Descriptor
EvIo::createStopped(): Cannot represent a stream of type user-space as a File Descriptor
NULL
cast=3
cast=3
TLS read pong
first=A buffered=0
direct buffered=5 read=BCDEF
select start=G buffered=0
select=1 key=tls buffered=5 read=HIJKL
wrapped start=M buffered=0
cast=3
cast=3
EvIo::createStopped(): 5 bytes of buffered data lost during stream conversion!
wrapped buffered=5 read=NOPQR
int(0)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_wrapper_read_lifetime() {
    super::Case::new("ev/descriptor_wrapper_read_lifetime.php", r#"<?php
final class ReadPacket {
    public function __construct(private string $bytes) {}

    public function __toString(): string {
        PacketStream::tryClose('string');
        return $this->bytes;
    }

    public function __destruct() {
        PacketStream::tryClose('result');
    }
}

final class PacketStream {
    public $context;
    public static $wrapper;
    public static $socket;

    public static function tryClose(string $phase): void {
        echo "$phase close=";
        var_dump(fclose(self::$wrapper));
    }

    public function stream_open($path, $mode, $options, &$opened): bool { return true; }
    public function stream_flush(): bool { return true; }
    public function stream_seek($offset, $whence): bool { return true; }

    public function stream_cast($mode): mixed {
        echo "cast=$mode\n";
        return $mode === STREAM_CAST_FOR_SELECT ? false : self::$socket;
    }

    public function stream_tell(): int {
        self::tryClose('tell');
        return 0;
    }

    public function stream_read($count): ReadPacket {
        return new ReadPacket(fread(self::$socket, $count) . '!');
    }

    public function stream_eof(): bool {
        self::tryClose('eof');
        return false;
    }
}

set_error_handler(static function (int $level, string $message): bool { echo $message, "\n"; return true; });
stream_wrapper_register('evpacket', PacketStream::class);
[PacketStream::$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$wrapper = PacketStream::$wrapper = fopen('evpacket://incoming', 'r');
stream_set_chunk_size($wrapper, 1);
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (EvIo $watcher) use ($wrapper): void {
    $packet = fread($wrapper, 7);
    echo "packet=$packet\n";
    $watcher->stop();
});
fwrite($peer, 'payload');
$watcher->start();
Ev::run(Ev::RUN_NOWAIT);
$watcher->stop();
PacketStream::tryClose('after');
restore_error_handler();
?>
"#)
        .phpt(&[])
        .check(r#"cast=3
cast=0
tell close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
cast=0
string close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
result close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
fread(): PacketStream::stream_read - read 1 bytes more data than requested (8 read, 7 max) - excess data will be lost
eof close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
packet=payload
after close=bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn descriptor_write_filter_queries() {
    super::Case::new(
        "ev/descriptor_write_filter_queries.php",
        r#"<?php
class InspectLogWrites extends php_user_filter
{
    private string $pending = '';

    public function filter($in, $out, &$consumed, $closing): int
    {
        $received = false;
        while ($bucket = stream_bucket_make_writeable($in)) {
            $received = true;
            $consumed += $bucket->datalen;
            $this->pending .= $bucket->data;
        }
        if ($this->pending !== '') {
            $meta = stream_get_meta_data($this->stream);
            printf("%s stream=%s position=%d size=%d\n", $received ? 'write' : 'flush',
                $meta['stream_type'], ftell($this->stream), fstat($this->stream)['size']);
        }
        if ($received) {
            return PSFS_FEED_ME;
        }
        if ($this->pending !== '') {
            stream_bucket_append($out, stream_bucket_new($this->stream, $this->pending));
            $this->pending = '';
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('inspect-log-writes', InspectLogWrites::class);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_filter_append($view, 'inspect-log-writes', STREAM_FILTER_WRITE);
var_dump(fwrite($view, 'first'), fsync($view));
var_dump(fwrite($view, 'second'), rewind($view), fread($view, 11));
fclose($view);
fclose($file);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"write stream=STDIO position=0 size=0
flush stream=STDIO position=0 size=0
int(5)
bool(true)
write stream=STDIO position=5 size=5
flush stream=STDIO position=5 size=5
int(6)
bool(true)
string(11) "firstsecond"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn embedded_io() {
    super::Case::new("ev/embedded_io.php", r#"<?php
$backends = Ev::supportedBackends() & Ev::embeddableBackends();
$backend = $backends & -$backends;
$inner = new EvLoop($backend);
$outer = EvLoop::defaultLoop();
[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
$deadline = $outer->timer(2., 0., static function () use ($outer) {
    echo "deadline expired\n";
    $outer->stop();
});
$io = $inner->io($reader, Ev::READ, static function ($watcher, $events) use ($reader, $outer, $deadline) {
    printf("read %d %s\n", $events, fread($reader, 4));
    $watcher->stop();
    $deadline->stop();
    $outer->stop();
});
$embed = new EvEmbed($inner, static function ($watcher, $events) {
    printf("embed %d\n", $events);
    $watcher->sweep();
});
$innerReference = WeakReference::create($inner);
var_dump(property_exists($embed, "other"), $embed->other === $inner);
unset($inner);
var_dump($innerReference->get() === $embed->other);
$send = $outer->timer(.02, 0., static function () use ($writer) {
    fwrite($writer, 'ping');
});
$outer->run();
$embed->stop();
$replacement = new EvLoop($backend);
$embed->set($replacement);
var_dump($innerReference->get() === null, $embed->other === $replacement);
fclose($reader);
fclose($writer);
?>
"#)
        .phpt(&[])
        .check(b"bool(true)\nbool(true)\nbool(true)\nembed 65536\nread 1 ping\nbool(true)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn embedded_pending() {
    super::Case::new("ev/embedded_pending.php", r#"<?php
$backends = Ev::supportedBackends() & Ev::embeddableBackends();
$inner = new EvLoop($backends & -$backends);
$outer = EvLoop::defaultLoop();
$embed = EvEmbed::createStopped($inner, null);
$embed->feed(Ev::CUSTOM);
$embed->feed(Ev::EMBED);
var_dump($embed->is_pending, $embed->clear(), $embed->is_pending);

[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$deadline = $outer->timer(2, 0, static function () use ($outer): void {
    echo "deadline expired\n";
    $outer->stop();
});
$read = $inner->io($reader, Ev::READ, static function (EvIo $io) use ($reader, $outer, $deadline): void {
    echo 'inner read ', fread($reader, 4), "\n";
    $io->stop();
    $deadline->stop();
    $outer->stop();
});
$embed->start();
fwrite($writer, 'ping');
$outer->run();
$embed->stop();
?>
"#)
        .phpt(&[])
        .check(b"bool(true)\nint(16842752)\nbool(false)\ninner read ping\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn embedded_retarget_cleanup() {
    super::Case::new("ev/embedded_retarget_cleanup.php", r#"<?php
class ConnectorCleanup {
    public int $loopId;
    public WeakReference $watcher;

    public function __destruct() {
        $embed = $this->watcher->get();
        $old = $embed?->other;
        printf("retired: old=%d data=%d active=%d\n",
            $old instanceof EvLoop && spl_object_id($old) === $this->loopId, $old?->data === $this, $embed?->is_active);
    }
}

$backends = Ev::supportedBackends() & Ev::embeddableBackends();
$backend = $backends & -$backends;
$cleanup = new ConnectorCleanup();
$old = new EvLoop($backend, $cleanup);
$cleanup->loopId = spl_object_id($old);
$weak = WeakReference::create($old);
$outer = new EvLoop();
$embed = $outer->embed($old, static function (EvEmbed $embed): void {
    $embed->sweep();
});
$cleanup->watcher = WeakReference::create($embed);
unset($cleanup, $old);

$replacement = new EvLoop($backend);
[$reader, $writer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$deadline = $outer->timer(2, 0, static function () use ($outer): void {
    echo "deadline expired\n";
    $outer->stop();
});
$read = $replacement->io($reader, Ev::READ, static function (EvIo $watcher, int $events) use ($reader, $deadline, $embed): void {
    printf("read=%d %s\n", $events === Ev::READ, fread($reader, 4));
    $watcher->stop();
    $deadline->stop();
    $embed->stop();
});

$embed->set($replacement);
var_dump($weak->get() === null, $embed->other === $replacement, $embed->is_active);
fwrite($writer, 'ping');
$outer->run();
fclose($reader);
fclose($writer);

$cleanup = new ConnectorCleanup();
$old = new EvLoop($backend, $cleanup);
$cleanup->loopId = spl_object_id($old);
$stopped = EvEmbed::createStopped($old, null);
$cleanup->watcher = WeakReference::create($stopped);
unset($cleanup, $old, $stopped);
?>
"#)
        .phpt(&[])
        .check(r#"retired: old=1 data=1 active=1
bool(true)
bool(true)
bool(true)
read=1 ping
retired: old=1 data=1 active=0
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn exit_after_rejected_status() {
    super::Case::new(
        "ev/exit_after_rejected_status.php",
        r#"<?php
final class StopReason {
    public function __toString(): string {
        return "worker stopped after retry\n";
    }
}

$loop = new EvLoop();
set_error_handler(static function (int $level, string $message): never {
    echo $message, "\n";
    throw new RuntimeException('exit status rejected');
});
foreach ([
    static function (): never { exit(7.5); },
    static function (): never {
        $leave = 'die';
        $leave(8.5);
    },
] as $stop) {
    $job = $loop->timer(0, 0, $stop);
    try {
        $loop->run();
    } catch (RuntimeException $error) {
        echo $error->getMessage(), "\n";
    }
}
restore_error_handler();

$job = $loop->timer(0, 0, static function (): never {
    echo "retry ran\n";
    exit(new StopReason());
});
$loop->run();
echo "worker returned unexpectedly\n";
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"Implicit conversion from float 7.5 to int loses precision
exit status rejected
Implicit conversion from float 8.5 to int loses precision
exit status rejected
retry ran
worker stopped after retry
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn exit_from_nested_callback() {
    super::Case::new(
        "ev/exit_from_nested_callback.php",
        r#"<?php
final class JobLease {
    public function __construct(private string $label) {}
    public function __destruct() {
        echo "release $this->label\n";
    }
}

$outer = new EvLoop();
$inner = new EvLoop();
$service = new JobLease('service');
register_shutdown_function(static function (): void {
    echo "shutdown\n";
});

$waiting = $inner->timer(0, 0, static function (): void {
    echo "waiting job ran unexpectedly\n";
}, priority: Ev::MINPRI);
$stop = $inner->timer(0, 0, static function (): never {
    $lease = new JobLease('inner');
    echo "inner job requests shutdown\n";
    exit(7);
}, priority: Ev::MAXPRI);
$dispatch = $outer->timer(0, 0, static function () use ($inner): void {
    $lease = new JobLease('outer');
    echo "outer job enters inner loop\n";
    try {
        $inner->run();
    } catch (Throwable $error) {
        echo "caught an exit unexpectedly\n";
    } finally {
        echo "finally ran unexpectedly\n";
    }
    echo "inner run returned unexpectedly\n";
});
$outer->run();
echo "outer run returned unexpectedly\n";
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"outer job enters inner loop
inner job requests shutdown
release inner
release outer
shutdown
release service
"#
        .as_bytes(),
        7,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn fiber_socket_requests() {
    super::Case::new("ev/fiber_socket_requests.php", r#"<?php
function request(string $name): array {
    [$server, $client] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
    $loop = new EvLoop();
    $watcher = $loop->io($server, Ev::READ, static function (EvIo $watcher, int $events) use ($server, $loop, $name): void {
        printf("%s read=%d depth=%d %s", $name, $events === Ev::READ, $loop->depth, fgets($server));
        try {
            $reply = Fiber::suspend("$name waiting");
            fwrite($server, "$reply\n");
        } finally {
            $watcher->stop();
        }
    });
    $fiber = new Fiber(static function () use ($loop, $name): string {
        try {
            $loop->run();
        } catch (RuntimeException $error) {
            return "$name " . $error->getMessage();
        }
        return "$name done";
    });

    fwrite($client, "$name request\n");
    return [$fiber, $watcher, $client];
}

[$first, $firstWatcher, $firstClient] = request('export');
[$second, $secondWatcher, $secondClient] = request('import');
echo $first->start(), "\n";
echo $second->start(), "\n";

$cleanup = EvTimer::createStopped(0, 0, static function (): void {
    echo "scheduler callback\n";
});
$cleanup->invoke(Ev::CUSTOM);
$first->throw(new RuntimeException('cancelled'));
echo $first->getReturn(), "\n";

$second->resume('accepted');
echo 'reply: ', fgets($secondClient);
echo $second->getReturn(), "\n";
var_dump($firstWatcher->is_active, $secondWatcher->is_active);
fclose($firstClient);
fclose($secondClient);
?>
"#)
        .phpt(&[])
        .check(r#"export read=1 depth=1 export request
export waiting
import read=1 depth=1 import request
import waiting
scheduler callback

Warning: EvLoop::run(): Stopping event loop because of uncaught exception in the callback in Standard input code on line 16
export cancelled
reply: accepted
import done
bool(false)
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn file_rotation() {
    super::Case::new(
        "ev/file_rotation.php",
        r#"<?php
$file = tempnam(sys_get_temp_dir(), 'ev-stat-');
try {
    file_put_contents($file, "ready\n");
    $loop = new EvLoop();
    $deadline = $loop->timer(3., 0., static function () use ($loop) {
        echo "deadline expired\n";
        $loop->stop();
    });
    $watcher = $loop->stat($file, .1, static function ($watcher, $events) use ($deadline) {
        $before = $watcher->prev();
        $after = $watcher->attr();
        printf("%d -> %d event=%d\n", $before['size'], $after['size'], $events);
        printf("previous rdev=%d blksize=%d\n", $before['rdev'], $before['blksize']);
        printf("current rdev=%d blksize=%d\n", $after['rdev'], $after['blksize']);
        $watcher->stop();
        $deadline->stop();
    });
    $append = $loop->timer(.02, 0., static function () use ($file) {
        file_put_contents($file, "rotated\n", FILE_APPEND);
    });
    printf("initial=%d\n", $watcher->attr()['size']);
    $loop->run();
} finally {
    unlink($file);
}
?>
"#,
    )
    .phpt(&[])
    .check(
        b"initial=6\n6 -> 14 event=4096\nprevious rdev=-1 blksize=-1\ncurrent rdev=-1 blksize=-1\n",
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[cfg(target_os = "macos")]
#[test]
fn filtered_descriptor() {
    super::Case::new(
        "ev/filtered_descriptor.php",
        r#"<?php
$stream = tmpfile();
fwrite($stream, 'data');
$filter = stream_filter_append($stream, 'string.toupper', STREAM_FILTER_READ);
$callback = static function (): void {};
var_dump(EvIo::createStopped($stream, Ev::READ, $callback));

stream_filter_remove($filter);
$io = EvIo::createStopped($stream, Ev::READ, $callback);
$descriptor = $io->fd;
var_dump(fstat($descriptor)['size']);
fclose($descriptor);
fclose($stream);
?>
"#,
    )
    .phpt(&[])
    .check(b"NULL\nint(4)\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn foreach_hooked_reinsert() {
    super::Case::new("ev/foreach_hooked_reinsert.php", r#"<?php
#[AllowDynamicProperties]
class HookedQueueTimer extends EvTimer {
    public int $counter = 7 { &get { return $this->counter; } }
}

foreach ([false, true] as $byRef) {
    foreach (['current', 'next', 'tail', 'append-before-delete', 'delete-suffix', 'declared'] as $case) {
        $timer = new HookedQueueTimer(30, 0, static function (): void {});
        $timer->first = 1;
        $timer->second = 2;
        $timer->third = 3;
        $seen = [];
        $changed = false;
        $visit = static function (string $key) use ($timer, $case, &$seen, &$changed): void {
            if (in_array($key, ['first', 'second', 'third', 'fourth'], true)) {
                $seen[] = "$key=" . $timer->$key;
            }
            $trigger = match ($case) {
                'tail', 'append-before-delete' => 'third',
                'delete-suffix' => 'second',
                'declared' => 'counter',
                default => 'first',
            };
            if ($changed || $key !== $trigger) {
                return;
            }
            $changed = true;
            if ($case === 'append-before-delete') {
                $timer->fourth = 4;
            }
            if ($case === 'delete-suffix') {
                unset($timer->second, $timer->third);
                $timer->second = 9;
                $timer->third = 8;
            } else {
                $target = in_array($case, ['next', 'declared'], true) ? 'second' : $trigger;
                unset($timer->$target);
                $timer->$target = 9;
            }
            if ($case !== 'append-before-delete') {
                $timer->fourth = 4;
            }
        };
        if ($byRef) {
            foreach ($timer as $key => &$value) {
                $visit($key);
            }
            unset($value);
        } else {
            foreach ($timer as $key => $value) {
                $visit($key);
            }
        }
        echo $case, ': ', implode(',', $seen), "\n";
    }
}
?>
"#)
        .phpt(&[])
        .check(r#"current: first=1,second=2,third=3,first=9,fourth=4
next: first=1,third=3,second=9,fourth=4
tail: first=1,second=2,third=3,fourth=4
append-before-delete: first=1,second=2,third=3,fourth=4,third=9
delete-suffix: first=1,second=2,third=8,fourth=4
declared: first=1,third=3,second=9,fourth=4
current: first=1,second=2,third=3,first=9,fourth=4
next: first=1,third=3,second=9,fourth=4
tail: first=1,second=2,third=3,fourth=4
append-before-delete: first=1,second=2,third=3,fourth=4,third=9
delete-suffix: first=1,second=2,third=8,fourth=4
declared: first=1,third=3,second=9,fourth=4
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn foreach_reinsert() {
    super::Case::new("ev/foreach_reinsert.php", r#"<?php
#[AllowDynamicProperties]
class QueueTimer extends EvTimer {}

foreach ([false, true] as $byRef) {
    foreach (['current', 'next', 'last'] as $case) {
        $timer = new QueueTimer(30, 0, static function (): void {});
        $timer->first = 1;
        $timer->second = 2;
        $timer->third = 3;
        $seen = [];
        $changed = false;
        $visit = static function (string $key, mixed &$value) use ($timer, $case, &$seen, &$changed): void {
            if (in_array($key, ['first', 'second', 'third', 'fourth'], true)) {
                $seen[] = "$key=$value";
            }
            if (!$changed && $key === ($case === 'last' ? 'third' : 'first')) {
                $changed = true;
                $target = $case === 'next' ? 'second' : $key;
                unset($timer->$target);
                $timer->$target = 9;
                $timer->fourth = 4;
            }
            if ($key === 'fourth') {
                $value *= 10;
            }
        };
        if ($byRef) {
            foreach ($timer as $key => &$value) {
                $visit($key, $value);
            }
            unset($value);
        } else {
            foreach ($timer as $key => $value) {
                $visit($key, $value);
            }
        }
        echo $case, ': ', implode(',', $seen), ' fourth=', $timer->fourth, "\n";
    }
}

$timer = new QueueTimer(30, 0, static function (): void {});
$timer->{'5'} = 7;
foreach ($timer as $key => $value) {
    if ($key == '5') {
        var_dump($key, $value);
    }
}
foreach ($timer as $key => &$value) {
    if ($key == '5') {
        var_dump($key);
        $value = 9;
    }
}
unset($value);
var_dump($timer->{'5'});
?>
"#)
        .phpt(&[])
        .check(r#"current: first=1,second=2,third=3,first=9,fourth=4 fourth=4
next: first=1,third=3,second=9,fourth=4 fourth=4
last: first=1,second=2,third=3,third=9,fourth=4 fourth=4
current: first=1,second=2,third=3,first=9,fourth=4 fourth=40
next: first=1,third=3,second=9,fourth=4 fourth=40
last: first=1,second=2,third=3,third=9,fourth=4 fourth=40
string(1) "5"
int(7)
string(1) "5"
int(9)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn forked_worker() {
    super::Case::new("ev/forked_worker.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(b"child loop rebuilt yes\nworker exit 23\nbool(true)\nbool(true)\nint(0)\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn http_request_lifecycle() {
    super::Case::new("ev/http_request_lifecycle.php", r#"<?php
$root = sys_get_temp_dir() . '/ev-http-' . bin2hex(random_bytes(8));
mkdir($root, 0700);
$server = null;
try {
    file_put_contents($root . '/index.php', <<<'PHP'
<?php
class QueueConfig {
    public function __construct(private string $job) {}
    public function __destruct() { echo "release $this->job\n"; }
}

$job = $_GET['job'];
putenv('LIBEV_FLAGS=' . ($job === 'hold' ? Ev::BACKEND_POLL : Ev::BACKEND_SELECT));
$loop = EvLoop::defaultLoop();
printf("%s backend=%d fresh=%d iteration=%d depth=%d pending=%d\n", $job, $loop->backend, $loop->data === null,
    $loop->iteration, $loop->depth, $loop->pending);
$loop->data = new QueueConfig($job);
register_shutdown_function(static function () use ($job): void {
    echo "shutdown $job\n";
});

if ($job === 'hold') {
    $timer = $loop->timer(60, 0, static function (): void { echo "unexpected timer\n"; });
    $timer->feed(Ev::CUSTOM);
    $signal = new EvSignal(SIGUSR1, static function (): void { echo "unexpected signal\n"; });
    Ev::feedSignalEvent(SIGUSR1);
    printf("queued=%d\n", $loop->pending);
} else {
    $signal = new EvSignal(SIGUSR1, static function (EvSignal $signal, int $events): void {
        echo "signal $events\n";
        $signal->stop();
    });
    $timer = $loop->timer(0, 0, static function (EvTimer $timer, int $events): void {
        echo "timer $events\n";
    });
    Ev::feedSignalEvent(SIGUSR1);
    $loop->run(Ev::RUN_NOWAIT);
    printf("active=%d:%d\n", $timer->is_active, $signal->is_active);
}
PHP);

    $executable = getenv('TEST_PHP_EXECUTABLE') ?: PHP_BINARY;
    putenv('PHP_CLI_SERVER_WORKERS');
    $server = proc_open([$executable, '-n', '-S', '127.0.0.1:0', '-t', $root], [
        0 => ['file', '/dev/null', 'r'],
        1 => ['file', '/dev/null', 'w'],
        2 => ['pipe', 'w'],
    ], $pipes);
    if ($server === false) {
        throw new RuntimeException('failed to start the CLI server');
    }
    $read = [$pipes[2]];
    $write = $except = [];
    if (stream_select($read, $write, $except, 3) !== 1 ||
        !preg_match('~\(http://(127\.0\.0\.1:[0-9]+)\) started~', fgets($pipes[2]), $startup)) {
        throw new RuntimeException('the CLI server did not report its bound address');
    }

    $context = stream_context_create(['http' => ['timeout' => 3, 'protocol_version' => 1.0]]);
    foreach (['hold', 'run', 'hold', 'run'] as $job) {
        $body = file_get_contents('http://' . $startup[1] . '/index.php?job=' . $job, false, $context);
        if ($body === false) {
            throw new RuntimeException('failed to read the HTTP response');
        }
        echo $body;
    }
} finally {
    if (is_resource($server)) {
        proc_terminate($server);
        fclose($pipes[2]);
        proc_close($server);
    }
    unlink($root . '/index.php');
    rmdir($root);
}
"#)
        .with_script()
        .phpt(&[])
        .check(r#"hold backend=2 fresh=1 iteration=0 depth=0 pending=0
queued=2
shutdown hold
release hold
run backend=1 fresh=1 iteration=0 depth=0 pending=0
signal 1024
timer 256
active=0:0
shutdown run
release run
hold backend=2 fresh=1 iteration=1 depth=0 pending=0
queued=2
shutdown hold
release hold
run backend=1 fresh=1 iteration=1 depth=0 pending=0
signal 1024
timer 256
active=0:0
shutdown run
release run
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn invalid_signal_delivery() {
    super::Case::new("ev/invalid_signal_delivery.php", r#"<?php
Ev::feedSignalEvent(0);
echo "unexpectedly returned\n";
?>
"#)
        .phpt(&["fatal_error_backtraces=0"])
        .check(b"\nFatal error: Ev::feedSignalEvent(): Invalid signal value in Standard input code on line 2\n", 255);
}

#[cfg(feature = "ext-ev")]
#[test]
fn job_retry() {
    super::Case::new("ev/job_retry.php", r#"<?php
$loop = new EvLoop();
$attempts = 0;
$job = $loop->timer(0, 0, static function () use (&$attempts) {
    echo 'attempt ', ++$attempts, "\n";
    if ($attempts === 1) {
        throw new RuntimeException('job unavailable');
    }
});
try {
    $loop->run();
} catch (RuntimeException $error) {
    echo 'caught ', $error->getMessage(), "\n";
    $job->set(0, 0);
    $job->start();
}
$loop->run();
echo "run finished\n";
?>
"#)
        .phpt(&[])
        .check(r#"attempt 1

Warning: EvLoop::run(): Stopping event loop because of uncaught exception in the callback in Standard input code on line 11
caught job unavailable
attempt 2
run finished
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn loop_argument_validation_order() {
    super::Case::new("ev/loop_argument_validation_order.php", r#"<?php
$loop = new EvLoop(data: 'original');
$queued = $loop->timer(0, 0, static function (): void {
    echo "original queue\n";
});
$replacement = null;
set_error_handler(static function (int $level, string $message) use ($loop, &$replacement): bool {
    echo str_contains($message, 'loses precision') ? "coercing run flags\n" : $message . "\n";
    $loop->__construct(data: 'replacement');
    $replacement = $loop->timer(0, 0, static function (): void {
        echo "replacement queue\n";
    });
    return true;
});
$loop->run(.5);
restore_error_handler();
echo "first run returned\n";
$loop->run();

eval(<<<'PHP'
declare(strict_types=1);
try {
    $loop->run(.5);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
(new ReflectionMethod(EvLoop::class, 'run'))->invoke($loop, .5);
$callback = static function (): void {};
try {
    $loop->check($callback, null, .5);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
$check = (new ReflectionMethod(EvLoop::class, 'check'))->invoke($loop, $callback, null, .5);
var_dump($check->priority);
PHP);

$uninitialized = unserialize('O:6:"EvLoop":0:{}');
$uninitialized->backend(1);
?>
"#)
        .phpt(&["fatal_error_backtraces=0"])
        .check(r#"coercing run flags
original queue
first run returned
replacement queue
EvLoop::run(): Argument #1 ($flags) must be of type int, float given

Deprecated: Implicit conversion from float 0.5 to int loses precision in Standard input code(21) : eval()'d code on line 7
EvLoop::check(): Argument #3 must be of type int, float given

Deprecated: Implicit conversion from float 0.5 to int loses precision in Standard input code(21) : eval()'d code on line 14
int(0)

Fatal error: EvLoop::backend(): Loop is not initialized in Standard input code on line 39
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-ev")]
#[test]
fn loop_phases() {
    super::Case::new(
        "ev/loop_phases.php",
        r#"<?php
$loop = new EvLoop();
$fork = $loop->fork(static function ($watcher, $events) {
    printf("fork %d\n", $events);
    $watcher->stop();
});
$prepare = $loop->prepare(static function ($watcher, $events) {
    printf("prepare %d\n", $events);
    $watcher->stop();
});
$check = $loop->check(static function ($watcher, $events) {
    printf("check %d\n", $events);
    $watcher->stop();
});
$loop->loopFork();
$loop->run(Ev::RUN_NOWAIT);
printf("iteration %d pending %d\n", $loop->iteration, $loop->pending);
?>
"#,
    )
    .phpt(&[])
    .check(
        b"fork 131072\nprepare 16384\ncheck 32768\niteration 1 pending 0\n",
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn loop_reconstruction() {
    super::Case::new(
        "ev/loop_reconstruction.php",
        r#"<?php
class QueueConfiguration {
    public function __construct(public string $name) {}

    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

$configuration = new QueueConfiguration('original');
$original = WeakReference::create($configuration);
$loop = new EvLoop(data: $configuration);
unset($configuration);

$queued = $loop->timer(0, 0, static function () use ($loop): void {
    echo 'queued job sees ', $loop->data->name, "\n";
}, priority: -1);
$reload = $loop->timer(0, 0, static function () use ($loop): void {
    echo "reload reactor\n";
    $loop->__construct(data: new QueueConfiguration('replacement'));
}, priority: 1);
$loop->run();
var_dump($original->get() !== null);

$next = $loop->timer(0, 0, static function () use ($loop): void {
    echo 'new job sees ', $loop->data->name, "\n";
});
$loop->run();
unset($reload, $queued, $next, $loop);
var_dump($original->get() !== null);

$default = EvLoop::defaultLoop();
$default->data = 'original';
$defaultJob = $default->timer(0, 0, static function (EvTimer $job) use ($default): void {
    $owner = $job->getLoop();
    var_dump($owner === $default, $owner->data);
}, priority: -1);
$defaultReload = $default->timer(0, 0, static function () use ($default): void {
    $default->__construct(data: 'replacement');
}, priority: 1);
$default->run();
var_dump(EvLoop::defaultLoop() === $default, $default->is_default_loop);
unset($defaultJob, $defaultReload, $default);

register_shutdown_function(static function () use ($original): void {
    echo "shutdown\n";
    var_dump($original->get() !== null);
});
"#,
    )
    .phpt(&[])
    .check(
        r#"reload reactor
queued job sees replacement
bool(true)
new job sees replacement
release replacement
bool(true)
bool(true)
string(11) "replacement"
bool(true)
bool(false)
shutdown
bool(true)
release original
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn loop_shutdown_teardown() {
    super::Case::new(
        "ev/loop_shutdown_teardown.php",
        r#"<?php
class ShutdownTimer extends EvTimer {
    public function __destruct() {
        echo "timer destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
    }
}

class PendingJobConfiguration {
    public function __construct(private EvTimer $watcher, private WeakReference $loop) {}

    public function __destruct() {
        echo "release custom configuration\n";
        var_dump($this->loop->get()?->data === $this);
        var_dump($this->watcher->getLoop(), $this->watcher->remaining, $this->watcher->clear());
    }
}

$loop = EvLoop::defaultLoop();

$custom = new EvLoop();
$detached = $custom->timer(60.0, 2.0, static function (): void {
    echo "detached callback\n";
});
$detached->feed(Ev::CUSTOM);
$custom->data = new PendingJobConfiguration($detached, WeakReference::create($custom));
unset($custom);
echo "detached watcher\n";
var_dump($detached->is_active, $detached->is_pending);
$detached->again();
$detached->invoke(Ev::CUSTOM);
var_dump($detached->getLoop(), $detached->remaining, $detached->clear());
$detached->stop();
var_dump($detached->is_active, $detached->is_pending);
$detached->start();
var_dump($detached->is_active, $detached->is_pending);
unset($detached);

$w = new ShutdownTimer(60, 2, function(){}, 'job');
$w->data = ['self'=>$w];
$w->feed(Ev::CUSTOM);
register_shutdown_function(static function () { echo "shutdown\n"; });
unset($w);
echo "done\n";
"#,
    )
    .phpt(&[])
    .check(
        r#"release custom configuration
bool(true)
NULL
float(0)
int(0)
detached watcher
bool(true)
bool(true)
NULL
float(0)
int(0)
bool(true)
bool(true)
bool(true)
bool(true)
done
shutdown
timer destructor
bool(true)
bool(true)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn loop_suspend_resume() {
    super::Case::new("ev/loop_suspend_resume.php", r#"<?php
foreach ([true, false] as $default) {
    echo $default ? "default loop\n" : "custom loop\n";
    $loop = $default ? EvLoop::defaultLoop() : new EvLoop();

    $relative = $loop->timer(60, 0, static function (EvTimer $timer, int $events): void {
        echo "relative timer event=$events\n";
        $timer->stop();
    });
    $absolute = $loop->periodic($loop->now() + .04, 0, null, static function (EvPeriodic $timer, int $events): void {
        echo "absolute deadline event=$events\n";
    });
    $schedules = 0;
    $recurring = $loop->periodic(0, 0, static function (EvPeriodic $timer, float $now) use (&$schedules): float {
        ++$schedules;
        return $now + 120;
    }, static function (): void {
        echo "unexpected recurrence\n";
    });
    $queued = $loop->timer(120, 0, static function (EvTimer $timer, int $events): void {
        echo "queued task event=$events\n";
        $timer->stop();
    });
    $queued->feed(Ev::CUSTOM);

    if ($default) {
        Ev::suspend();
    } else {
        $loop->suspend();
    }
    $frozen = $loop->now();
    $remaining = $relative->remaining;
    $oldDeadline = $recurring->at();
    Ev::sleep(.08);
    printf("paused frozen=%d unchanged=%d pending=%d schedules=%d\n", $loop->now() === $frozen,
        $relative->remaining === $remaining, $loop->pending, $schedules);

    if ($default) {
        Ev::resume();
    } else {
        $loop->resume();
    }
    printf("resumed clock=%d preserved=%d rescheduled=%d pending=%d schedules=%d\n", $loop->now() > $frozen,
        abs($relative->remaining - $remaining) < .005, $recurring->at() > $oldDeadline, $loop->pending, $schedules);
    $loop->run(Ev::RUN_NOWAIT);
    printf("still active relative=%d absolute=%d pending=%d\n", $relative->is_active, $absolute->is_active, $loop->pending);

    $relative->set(0, 0);
    $loop->run(Ev::RUN_NOWAIT);
    $recurring->stop();
}
"#)
        .phpt(&[])
        .check(r#"default loop
paused frozen=1 unchanged=1 pending=1 schedules=1
resumed clock=1 preserved=1 rescheduled=1 pending=1 schedules=2
queued task event=16777216
absolute deadline event=512
still active relative=1 absolute=0 pending=0
relative timer event=256
custom loop
paused frozen=1 unchanged=1 pending=1 schedules=1
resumed clock=1 preserved=1 rescheduled=1 pending=1 schedules=2
queued task event=16777216
absolute deadline event=512
still active relative=1 absolute=0 pending=0
relative timer event=256
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn native_cycle_visibility() {
    super::Case::new(
        "ev/native_cycle_visibility.php",
        r#"<?php
class PendingJob {
    public EvWatcher|EvLoop $owner;
    public function __construct(private string $name) {}
    public function __invoke(): void {}
    public function __destruct() { echo "release ", $this->name, "\n"; }
}

class VisibleTimer extends EvTimer {
    public ?PendingJob $job = null;
}

function callbackJob(): WeakReference {
    $loop = EvLoop::defaultLoop();
    $job = new PendingJob('callback');
    $job->owner = $loop->timer(60.0, 0.0, $job);
    $job->owner->stop();
    return WeakReference::create($job->owner);
}

function dataJob(string $name, bool $materialize): WeakReference {
    $job = new PendingJob($name);
    $job->owner = EvTimer::createStopped(60.0, 0.0, static function (): void {}, $job);
    if ($materialize) {
        (array) $job->owner;
    }
    return WeakReference::create($job->owner);
}

function loopJob(): WeakReference {
    $job = new PendingJob('loop data');
    $job->owner = new EvLoop(data: $job);
    return WeakReference::create($job->owner);
}

function visibleJob(): WeakReference {
    $job = new PendingJob('visible');
    $job->owner = new VisibleTimer(60.0, 0.0, static function (): void {});
    $job->owner->stop();
    $job->owner->job = $job;
    return WeakReference::create($job->owner);
}

$references = [
    callbackJob(),
    dataJob('watcher data', false),
    dataJob('materialized data', true),
    loopJob(),
    visibleJob(),
];
echo "collect\n";
var_dump(gc_collect_cycles());
foreach ($references as $reference) {
    var_dump($reference->get() !== null);
}
echo "done\n";
"#,
    )
    .phpt(&[])
    .check(
        r#"collect
release visible
int(2)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
done
release callback
release watcher data
release materialized data
release loop data
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn nested_stream_cast() {
    super::Case::new("ev/nested_stream_cast.php", r#"<?php
final class NestedDescriptorWrapper {
    public $context;
    public static array $routes = [];
    public static $protectedStream;
    private string $layer;

    public function stream_open($path, $mode, $options, &$opened) {
        $this->layer = substr($path, strlen('evecast://'));
        return true;
    }

    public function stream_cast($mode) {
        echo "$this->layer cast=$mode\n";
        if ($this->layer === 'inner') {
            var_dump(fclose(self::$protectedStream));
        }
        return self::$routes[$this->layer][$mode] ?? false;
    }

    public function stream_flush() { echo "$this->layer flush\n"; return true; }
    public function stream_seek($offset, $whence) { echo "$this->layer seek=$offset,$whence\n"; return true; }
    public function stream_tell() { echo "$this->layer tell\n"; return 0; }
}

function watchPing($stream, $peer): void {
    $watcher = EvIo::createStopped($stream, Ev::READ, static function (EvIo $watcher): void {
        $view = $watcher->fd;
        echo 'received ', fread($view, 4), "\n";
        fclose($view);
        $watcher->stop();
    });
    fwrite($peer, 'ping');
    $watcher->start();
    Ev::run(Ev::RUN_NOWAIT);
    $watcher->stop();
}

stream_wrapper_register('evecast', NestedDescriptorWrapper::class);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});

[$filtered, $filteredPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
[$fallback, $fallbackPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
stream_filter_append($filtered, 'string.toupper', STREAM_FILTER_READ);
NestedDescriptorWrapper::$routes['route'] = [STREAM_CAST_FOR_SELECT => $filtered, STREAM_CAST_AS_STREAM => $fallback];
$route = fopen('evecast://route', 'r');
watchPing($route, $fallbackPeer);

[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$inner = fopen('evecast://inner', 'r');
NestedDescriptorWrapper::$routes['inner'] = [STREAM_CAST_AS_STREAM => $source];
NestedDescriptorWrapper::$routes['outer'] = [STREAM_CAST_AS_STREAM => $inner];
$outer = fopen('evecast://outer', 'r');
NestedDescriptorWrapper::$protectedStream = $outer;
watchPing($outer, $peer);
var_dump(fclose($outer));

[$buffered, $bufferedPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
fwrite($bufferedPeer, 'ping');
echo fread($buffered, 1), "\n";
NestedDescriptorWrapper::$routes['buffer'] = [STREAM_CAST_FOR_SELECT => $buffered];
$wrapper = fopen('evecast://buffer', 'r');
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
var_dump($watcher instanceof EvIo);
echo fread($buffered, 3), "\n";
restore_error_handler();
?>
"#)
        .phpt(&[])
        .check(r#"route cast=3
EvIo::createStopped(): Cannot cast a filtered stream on this system
route cast=0
route flush
route seek=0,0
route tell
route cast=0
received ping
outer cast=3
outer cast=0
inner cast=0
fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
outer flush
outer seek=0,0
outer tell
outer cast=0
inner flush
inner seek=0,0
inner tell
inner cast=0
fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
received ping
bool(true)
p
buffer cast=3
EvIo::createStopped(): 3 bytes of buffered data lost during stream conversion!
buffer cast=3
EvIo::createStopped(): 3 bytes of buffered data lost during stream conversion!
bool(true)
ing
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn object_lifecycle() {
    super::Case::new("ev/object_lifecycle.php", r#"<?php
class Observer extends EvWatcher {
    public string $label = 'observer';
}
$observer = new Observer();
ob_start();
var_dump($observer);
echo preg_replace('/#\d+/', '#id', ob_get_clean());
var_dump(get_object_vars($observer));

foreach ([Ev::class, EvLoop::class, EvTimer::class] as $class) {
    try {
        $value = (new ReflectionClass($class))->newInstanceWithoutConstructor();
        echo get_class($value), "\n";
    } catch (ReflectionException $error) {
        echo $error->getMessage(), "\n";
    }
}
$loop = new EvLoop(data: 'old');
$data =& $loop->data;
$loop->__construct(data: 'new', io_interval: .25, timeout_interval: .5);
var_dump($data, $loop->data, $loop->is_default_loop, $loop->io_interval, $loop->timeout_interval);
?>
"#)
        .phpt(&[])
        .check(r#"object(Observer)#id (0) {
}
array(5) {
  ["is_active"]=>
  NULL
  ["data"]=>
  NULL
  ["is_pending"]=>
  NULL
  ["priority"]=>
  NULL
  ["label"]=>
  string(8) "observer"
}
Class Ev is an internal class marked as final that cannot be instantiated without invoking its constructor
Class EvLoop is an internal class marked as final that cannot be instantiated without invoking its constructor
EvTimer
string(3) "old"
string(3) "new"
bool(false)
float(0.25)
float(0.5)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn original_trace_args() {
    super::Case::new("ev/original_trace_args.php", r#"<?php
$task = new EvTimer(0, 0, static function (): void {
    $caller = debug_backtrace(0, 2)[1];
    var_dump($caller['args'][0]);
    throw new RuntimeException('task failed');
});
try {
    @Ev::run('1');
} catch (RuntimeException $error) {
    foreach ($error->getTrace() as $frame) {
        if (($frame['class'] ?? null) === Ev::class) {
            var_dump($frame['args'][0]);
        }
    }
}

try {
    EvTimer::createStopped(1, [], static function (): void {});
} catch (TypeError $error) {
    var_dump($error->getTrace()[0]['args'][0]);
}

$callback = static function (): void {};
try {
    EvFork::createStopped(callback: $callback);
} catch (ArgumentCountError $error) {
    $args = $error->getTrace()[0]['args'];
    var_dump(count($args), array_key_exists(0, $args) && $args[0] === null, ($args[1] ?? null) === $callback);
}

EvTimer::createStopped(1, -1, static function (): void {});
?>
"#)
        .phpt(&["zend.exception_ignore_args=0", "fatal_error_backtraces=1"])
        .check(r#"string(1) "1"
string(1) "1"
int(1)
int(2)
bool(true)
bool(true)

Fatal error: EvTimer::createStopped(): repeat value must be >= 0. in Standard input code on line 31
Stack trace:
#0 Standard input code(31): EvTimer::createStopped(1, -1, Object(Closure))
#1 {main}
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-ev")]
#[test]
fn periodic_callback_registration() {
    super::Case::new("ev/periodic_callback_registration.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(r#"loop factory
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
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn periodic_reconfigure() {
    super::Case::new(
        "ev/periodic_reconfigure.php",
        r#"<?php
$original = static function ($watcher, $now) {
    echo "original\n";
    return $now + 60.;
};
$replacement = static function ($watcher, $now) {
    echo "replacement\n";
    return $now + 120.;
};
$job = EvPeriodic::createStopped(0., 0., $original, static function () {});
$loop = $job->getLoop();

$job->set(0., 0., 'unregistered_ev_rescheduler');
$job->start();
var_dump($job->at() > $loop->now());
$job->stop();

$job->set(0., 0., $replacement);
$job->start();
var_dump($job->at() > $loop->now());
$job->stop();

$job->set(0., 0., null);
$job->start();
var_dump($job->at() === $loop->now());
$job->stop();

$offset = $loop->now() + 180.;
$job->set($offset, 0., $replacement);
$job->start();
var_dump($job->at() === $offset);
$job->stop();
?>
"#,
    )
    .phpt(&[])
    .check(
        b"original\nbool(true)\nreplacement\nbool(true)\nbool(true)\nbool(true)\n",
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn periodic_reschedule() {
    super::Case::new("ev/periodic_reschedule.php", r#"<?php
$loop = new EvLoop();
$schedules = 0;
$deadline = $loop->timer(2., 0., static function () use ($loop) {
    echo "deadline expired\n";
    $loop->stop();
});
$periodic = $loop->periodic(0., 0., static function ($watcher, $now) use (&$schedules) {
    ++$schedules;
    return $now + .02;
}, static function ($watcher, $events) use (&$schedules, $deadline) {
    printf("event=%d schedules=%d future=%d\n", $events, $schedules, $watcher->at() > $watcher->getLoop()->now());
    $watcher->stop();
    $deadline->stop();
});
$loop->run();
?>
"#)
        .phpt(&[])
        .check(b"event=512 schedules=2 future=1\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn periodic_timestamp_bounds() {
    super::Case::new("ev/periodic_timestamp_bounds.php", r#"<?php
foreach ([NAN, INF, -INF, 0.0] as $scheduled) {
    $now = null;
    $watcher = EvPeriodic::createStopped(0, 0, static function (EvPeriodic $watcher, float $time) use ($scheduled, &$now): float {
        $now = $time;
        return $scheduled;
    }, static function (): void {});
    $watcher->start();
    $at = $watcher->at();
    var_dump(is_nan($at), $at === INF, $at === $now);
    $watcher->stop();
}
?>
"#)
        .phpt(&[])
        .check(r#"bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn phase_read_only() {
    super::Case::new("ev/phase_read_only.php", r#"<?php
$loop = new EvLoop();
$prepare = $loop->prepare(static function (EvWatcher $watcher, int $events): void {
    echo 'prepare event=', $events, "\n";
    $watcher->stop();
});
$loop->run(Ev::RUN_NOWAIT);
echo get_class($prepare), "\n";
echo get_class(EvPrepare::createStopped(static function (): void {})), "\n";
echo get_class($loop->fork(static function (): void {})), "\n";
echo get_class(EvFork::createStopped(static function (): void {})), "\n";
$active = new ReflectionProperty(EvWatcher::class, 'is_active');
$active->setRawValue($prepare, true);
"#)
        .phpt(&["zend.exception_ignore_args=0", "fatal_error_backtraces=1"])
        .check(r#"prepare event=16384
EvPrepare
EvPrepare
EvFork
EvFork

Fatal error: ReflectionProperty::setRawValue(): Cannot write property in Standard input code on line 13
Stack trace:
#0 Standard input code(13): ReflectionProperty->setRawValue(Object(EvPrepare), true)
#1 {main}
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-ev")]
#[test]
fn priority_assignment() {
    super::Case::new(
        "ev/priority_assignment.php",
        r#"<?php
$job = EvTimer::createStopped(0, 0, static function (): void {}, priority: 1);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});
foreach ([4.9, -4.9, '2', [], 0.0, -0.0] as $priority) {
    $job->priority = $priority;
    var_dump($job->priority);
}
restore_error_handler();
$job->priority = -1;
var_dump($job->priority);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"main(): Priority value must not exceed INT_MAX
int(1)
main(): Priority value must be bigger than INT_MIN
int(1)
main(): Priority value must not exceed INT_MAX
int(1)
main(): Priority value must not exceed INT_MAX
int(1)
int(0)
main(): Priority value must be bigger than INT_MIN
int(0)
int(-1)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn process_supervisor() {
    super::Case::new("ev/process_supervisor.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(b"bool(true)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn property_comparison() {
    super::Case::new(
        "ev/property_comparison.php",
        r#"<?php
foreach (['debug', 'cast', 'vars', 'json', 'serialize', 'export'] as $operation) {
    $left = new EvLoop(data: 'left');
    $right = new EvLoop(data: 'right');
    $before = $left == $right;
    ob_start();
    match ($operation) {
        'debug' => var_dump($left),
        'cast' => (array) $left,
        'vars' => get_object_vars($left),
        'json' => json_encode($left),
        'serialize' => serialize($left),
        'export' => var_export($left, true),
    };
    ob_end_clean();
    printf("%s %d -> %d\n", $operation, $before, $left == $right);
}

$left = new EvLoop(data: 'same');
$right = new EvLoop(data: 'same');
get_object_vars($left);
get_object_vars($right);
$left->__construct(data: 'new');
var_dump($left == $right);
get_object_vars($left);
var_dump($left == $right);

$left = new EvLoop(data: 'same');
$right = new EvLoop(data: 'same');
unset($left->data);
var_dump($left->data, $left == $right);
unset($right->data);
var_dump($left == $right);

$left = EvTimer::createStopped(3, 2, static function () {}, 'same');
$right = EvTimer::createStopped(3, 2, static function () {}, 'same');
$alias =& $left->data;
get_object_vars($left);
get_object_vars($right);
$alias = 'changed';
var_dump($left == $right);
$left->data = 'same';
var_dump($alias, $left->data, $left == $right);
get_object_vars($left);
var_dump($left == $right);
$left->feed(Ev::CUSTOM);
var_dump($left == $right);
get_object_vars($left);
var_dump($left == $right);
$left->clear();

$left = new EvLoop();
$right = new EvLoop();
$left->data = $left;
$right->data = $right;
var_dump($left == $right);
get_object_vars($left);
get_object_vars($right);
try {
    var_dump($left == $right);
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
$left->data = $right->data = null;
get_object_vars($left);
get_object_vars($right);
var_dump($left == $right);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"debug 1 -> 1
cast 1 -> 0
vars 1 -> 0
json 1 -> 0
serialize 1 -> 0
export 1 -> 0
bool(true)
bool(false)
string(4) "same"
bool(false)
bool(true)
bool(false)
string(7) "changed"
string(4) "same"
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
Nesting level too deep - recursive dependency?
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn serialization() {
    super::Case::new("ev/serialization.php", r#"<?php
$loop = new EvLoop(data: 'state', io_interval: 0.25, timeout_interval: 0.5);
$timer = $loop->timer(60, 2, static function () {}, 'tick', 1);
$timer->stop();
$timer->set(3, 2);
$timer->feed(Ev::CUSTOM);
$loopWire = serialize($loop);
echo str_replace('s:7:"backend";i:' . $loop->backend . ';', 's:7:"backend";i:BACKEND;', $loopWire), "\n";
echo serialize($timer), "\n";
$timer->clear();
var_dump(str_contains(serialize($timer), 's:10:"is_pending";b:0;'));

class SleepTimer extends EvTimer {
    public function __sleep(): array {
        return ['remaining', 'repeat', 'data'];
    }
}
$child = new SleepTimer(60, 1, static function () {}, 'job');
$child->stop();
$child->set(7, 1);
echo serialize($child), "\n";
?>
"#)
        .phpt(&[])
        .check(r#"O:6:"EvLoop":8:{s:4:"data";s:5:"state";s:7:"backend";i:BACKEND;s:15:"is_default_loop";b:0;s:9:"iteration";i:0;s:7:"pending";i:1;s:11:"io_interval";d:0.25;s:16:"timeout_interval";d:0.5;s:5:"depth";i:0;}
O:7:"EvTimer":6:{s:9:"is_active";b:0;s:4:"data";s:4:"tick";s:10:"is_pending";b:1;s:8:"priority";i:1;s:6:"repeat";d:2;s:9:"remaining";d:3;}
bool(true)
O:10:"SleepTimer":3:{s:9:"remaining";d:7;s:6:"repeat";d:1;s:4:"data";s:3:"job";}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn signal_loop_initialization_order() {
    super::Case::new(
        "ev/signal_loop_initialization_order.php",
        r#"<?php
putenv('LIBEV_FLAGS=' . Ev::BACKEND_POLL);
try {
    Ev::run([]);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

putenv('LIBEV_FLAGS=' . Ev::BACKEND_SELECT);
foreach ([[], [[]], [SIGUSR1, SIGUSR2]] as $arguments) {
    try {
        Ev::feedSignalEvent(...$arguments);
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

putenv('LIBEV_FLAGS=' . Ev::BACKEND_POLL);
$loop = EvLoop::defaultLoop(Ev::BACKEND_POLL, 'ignored');
var_dump($loop->backend() === Ev::BACKEND_SELECT, $loop->data);
$watcher = $loop->signal(SIGUSR1, static function (): void {});
set_error_handler(static function (int $level, string $message) use ($loop): bool {
    echo str_contains($message, 'loses precision') ? "coercing signal\n" : $message . "\n";
    $loop->__construct(Ev::BACKEND_POLL | Ev::FLAG_NOENV);
    return true;
});
Ev::feedSignalEvent(signum: SIGUSR1 + .5);
restore_error_handler();
var_dump($loop->backend() === Ev::BACKEND_POLL, $watcher->is_pending, $watcher->clear());
$watcher->stop();
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"Ev::run(): Argument #1 ($flags) must be of type int, array given
Ev::feedSignalEvent() expects exactly 1 argument, 0 given
Ev::feedSignalEvent(): Argument #1 ($signum) must be of type int, array given
Ev::feedSignalEvent() expects exactly 1 argument, 2 given
bool(true)
NULL
coercing signal
bool(true)
bool(true)
int(1024)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn spl_object_backing() {
    super::Case::new(
        "ev/spl_object_backing.php",
        r#"<?php
$timer = EvTimer::createStopped(30, 0, static function (): void {});
$loop = new EvLoop();
$queue = new ArrayObject(['pending' => 1]);
set_error_handler(static function (int $level, string $message): bool {
    return $level === E_DEPRECATED;
});
foreach ([
    static fn() => new ArrayObject($timer),
    static fn() => new ArrayIterator($loop),
    static fn() => $queue->exchangeArray($timer),
] as $action) {
    try {
        $action();
    } catch (InvalidArgumentException $error) {
        echo $error->getMessage(), "\n";
    }
}
restore_error_handler();
var_dump($queue->getArrayCopy());
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"Overloaded object of type EvTimer is not compatible with ArrayObject
Overloaded object of type EvLoop is not compatible with ArrayIterator
Overloaded object of type EvTimer is not compatible with ArrayObject
array(1) {
  ["pending"]=>
  int(1)
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn stopped_keepalive() {
    super::Case::new(
        "ev/stopped_keepalive.php",
        r#"<?php
function dispatchJobs(EvTimer $unreferenced): void {
    $job = new EvTimer(3, 0, static function (): void {
        echo "dispatch job\n";
    });
    Ev::run(Ev::RUN_ONCE);
    var_dump($job->is_active);

    var_dump($unreferenced->keepalive(true));
    $job->stop();
    $job->set(0, 0);
    $job->start();
    Ev::run(Ev::RUN_ONCE);
}

$stopped = EvTimer::createStopped(60, 0, static function (): void {});
var_dump($stopped->keepalive(false));
dispatchJobs($stopped);

$reset = new EvTimer(60, 0, static function (): void {});
var_dump($reset->keepalive(false));
$reset->again();
var_dump($reset->is_active);
dispatchJobs($reset);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"bool(true)
bool(true)
bool(false)
dispatch job
bool(true)
bool(false)
bool(true)
bool(false)
dispatch job
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn stopped_signal_configuration() {
    super::Case::new(
        "ev/stopped_signal_configuration.php",
        r#"<?php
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
"#,
    )
    .phpt(&[])
    .check(b"bool(true)\nbool(false)\nsignal matched=1 event=1024\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn tcp_request() {
    super::Case::new("ev/tcp_request.php", r#"<?php
$listener = stream_socket_server("tcp://127.0.0.1:0");
$client = stream_socket_client("tcp://" . stream_socket_get_name($listener, false));
stream_set_blocking($listener, false);
stream_set_blocking($client, false);

$loop = new EvLoop(data: 'HTTP');
$deadline = $loop->timer(2., 0., static function () use ($loop) {
    echo "deadline expired\n";
    $loop->stop();
});
$accept = $loop->io($listener, Ev::READ, static function ($watcher, $events) use ($listener) {
    $connection = stream_socket_accept($listener, 0.);
    stream_set_blocking($connection, true);
    stream_set_timeout($connection, 1);
    $request = fgets($connection);
    printf("%s read=%d %s", $watcher->getLoop()->data, $events, $request);
    fwrite($connection, "HTTP/1.0 204 No Content\r\n\r\n");
    $watcher->stop();
    fclose($connection);
});
$response = $loop->io($client, Ev::READ, static function ($watcher) use ($client, $deadline) {
    printf("%s\n", trim(fgets($client)));
    $watcher->stop();
    $deadline->stop();
});
fwrite($client, "GET /health HTTP/1.0\n");
$loop->run();
var_dump($accept->is_active, $response->is_active, $deadline->is_active, $loop->depth);
fclose($client);
fclose($listener);
?>
"#)
        .phpt(&[])
        .check(b"HTTP read=1 GET /health HTTP/1.0\nHTTP/1.0 204 No Content\nbool(false)\nbool(false)\nbool(false)\nint(0)\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn tcp_request_peek() {
    super::Case::new(
        "ev/tcp_request_peek.php",
        r#"<?php
$listener = stream_socket_server('tcp://127.0.0.1:0');
$client = stream_socket_client('tcp://' . stream_socket_get_name($listener, false));
$server = stream_socket_accept($listener, 1);

$sender = 'previous';
$descriptor = socket_import_stream($server);
socket_set_option($descriptor, SOL_SOCKET, SO_RCVTIMEO, ['sec' => 0, 'usec' => 10000]);
stream_set_timeout($server, 0, 1000);
var_dump(stream_socket_recvfrom($server, 2, 0, $sender), $sender);
var_dump(stream_get_meta_data($server)['timed_out']);
stream_set_blocking($server, false);
var_dump(stream_socket_recvfrom($server, 2, 0, $sender), $sender);

$loop = new EvLoop();
$watcher = $loop->io($server, Ev::READ, static function (EvIo $watcher) use ($server): void {
    $prefix = stream_socket_recvfrom($server, 2, STREAM_PEEK, $sender);
    var_dump($prefix, $sender);
    if ($prefix === 'PI') {
        var_dump(stream_socket_recvfrom($server, 1, STREAM_OOB, $urgent), $urgent);
    }
    var_dump(stream_socket_recvfrom($server, 5, 0, $sender), $sender);
    if ($prefix === '') {
        $watcher->stop();
    }
});

fwrite($client, "PING\n");
var_dump(stream_socket_sendto($client, '!', STREAM_OOB));
$read = $write = [];
$except = [$server];
var_dump(stream_select($read, $write, $except, 1));
$loop->run(Ev::RUN_ONCE);
fclose($client);
$loop->run(Ev::RUN_ONCE);
var_dump($watcher->is_active, feof($server));

fclose($server);
fclose($listener);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"bool(false)
NULL
bool(false)
bool(false)
NULL
int(1)
int(1)
string(2) "PI"
string(0) ""
string(1) "!"
string(0) ""
string(5) "PING
"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn uninitialized_properties() {
    super::Case::new(
        "ev/uninitialized_properties.php",
        r#"<?php
class DeferredTimer extends EvTimer {}
$timer = (new ReflectionClass(DeferredTimer::class))->newInstanceWithoutConstructor();
$timer->data = 'ignored';
$timer->repeat = 1.0;
$timer->priority = 1;
var_dump($timer->data, $timer->repeat, $timer->priority, $timer->is_active);
var_dump(isset($timer->data), empty($timer->repeat), property_exists($timer, 'remaining'));
var_dump($timer);

$restored = unserialize('O:7:"EvTimer":1:{s:4:"data";i:3;}');
var_dump($restored->data, isset($restored->data), ((array) $restored)['data']);

$timer->__construct(60, 1, static function () {}, 'armed');
var_dump($timer->data, $timer->repeat, $timer->is_active);
$timer->stop();
$data = null;
$timer->data =& $data;
var_dump($timer->data, isset($timer->data), empty($timer->data));
$data = 'updated';
var_dump($timer->data, isset($timer->data), empty($timer->data));

$embed = (new ReflectionClass(EvEmbed::class))->newInstanceWithoutConstructor();
var_dump(property_exists($embed, 'other'), $embed->other);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"NULL
NULL
NULL
NULL
bool(false)
bool(true)
bool(true)
object(DeferredTimer)#@ID2@ (0) {
}
NULL
bool(false)
int(3)
string(5) "armed"
float(1)
bool(true)
NULL
bool(true)
bool(true)
string(7) "updated"
bool(true)
bool(false)
bool(true)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn uninitialized_read_only() {
    super::Case::new(
        "ev/uninitialized_read_only.php",
        r#"<?php
$timer = (new ReflectionClass(EvTimer::class))->newInstanceWithoutConstructor();
$timer->remaining = 1.0;
?>
"#,
    )
    .phpt(&[])
    .check(
        b"\nFatal error: main(): Cannot write property in Standard input code on line 3\n",
        255,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn unset_native_property_order() {
    super::Case::new(
        "ev/unset_native_property_order.php",
        r#"<?php
#[AllowDynamicProperties]
class QueueTimer extends EvTimer {
    public string $queue = 'retry';
    public int $unassigned;
}

function exportFields(object $object): void {
    $iteration = [];
    foreach ($object as $key => $value) {
        $iteration[] = $key;
    }
    $serialized = (array) unserialize(serialize($object), ['allowed_classes' => false]);
    unset($serialized['__PHP_Incomplete_Class_Name']);
    foreach ([
        'foreach' => $iteration,
        'cast' => array_keys((array) $object),
        'vars' => array_keys(get_object_vars($object)),
        'serialize' => array_keys($serialized),
    ] as $format => $fields) {
        echo $format, ' ', implode(',', $fields), "\n";
    }
}

$timer = new QueueTimer(30, 0, static function (): void {}, 'job');
$timer->label = 'ready';
unset($timer->is_active, $timer->priority, $timer->remaining);
exportFields($timer);
var_dump($timer->is_active, $timer->priority);

$loop = new EvLoop(Ev::BACKEND_SELECT | Ev::FLAG_NOENV, 'retry');
(array) $loop;
unset($loop->backend, $loop->iteration, $loop->data);
exportFields($loop);
var_dump($loop->backend() === Ev::BACKEND_SELECT, $loop->data);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"foreach is_active,data,is_pending,priority,repeat,remaining,queue,label
cast is_active,data,is_pending,priority,repeat,remaining,queue,label
vars is_active,data,is_pending,priority,repeat,remaining,queue,label
serialize is_active,data,is_pending,priority,repeat,remaining,queue,label
bool(true)
int(0)
foreach data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
cast data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
vars data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
serialize data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
bool(true)
string(5) "retry"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn user_stream_cast() {
    super::Case::new("ev/user_stream_cast.php", r#"<?php
class DescriptorWrapper
{
    public $context;
    public static $descriptor;
    public static bool $selectable;

    public function stream_open($path, $mode, $options, &$opened_path)
    {
        return true;
    }

    public function stream_flush()
    {
        echo "flush\n";
        return true;
    }

    public function stream_seek($offset, $whence)
    {
        echo "seek=$offset,$whence\n";
        return true;
    }

    public function stream_tell()
    {
        echo "tell\n";
        return 0;
    }

    public function stream_cast($mode)
    {
        echo "cast=$mode\n";
        if ($mode === STREAM_CAST_FOR_SELECT && !self::$selectable) {
            return false;
        }
        return self::$descriptor;
    }
}

stream_wrapper_register('evdescriptor', DescriptorWrapper::class);
DescriptorWrapper::$descriptor = tmpfile();
fwrite(DescriptorWrapper::$descriptor, 'data');
foreach ([true, false] as $selectable) {
    DescriptorWrapper::$selectable = $selectable;
    $stream = fopen('evdescriptor://file', 'r');
    $watcher = EvIo::createStopped($stream, Ev::READ, static function () {});
    $view = $watcher->fd;
    var_dump(fstat($view)['size']);
    fclose($view);
    fclose($stream);
}
fclose(DescriptorWrapper::$descriptor);

[DescriptorWrapper::$descriptor, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
DescriptorWrapper::$selectable = true;
$stream = fopen('evdescriptor://socket', 'r');
$watcher = EvIo::createStopped($stream, Ev::READ, static function () {});
$view = $watcher->fd;
var_dump(stream_get_meta_data($view)['blocked']);
fwrite($view, 'ok');
echo fread($peer, 2), "\n";
fclose($view);
fclose($stream);
fclose(DescriptorWrapper::$descriptor);
fclose($peer);
?>
"#)
        .phpt(&[])
        .check(b"cast=3\ncast=3\nint(4)\ncast=3\ncast=0\nflush\nseek=0,0\ntell\ncast=0\nint(4)\ncast=3\ncast=3\nbool(true)\nok\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_argument_validation_order() {
    super::Case::new(
        "ev/watcher_argument_validation_order.php",
        r#"<?php
$callback = static function (): void {};
$loop = new EvLoop(Ev::BACKEND_SELECT | Ev::FLAG_NOENV);
$stat = EvStat::createStopped(__FILE__, 0, $callback);
$invalid = "logs\0archive";
$stringable = new class {
    public function __toString(): string {
        echo "coercing path\n";
        return "logs\0archive";
    }
};

foreach ([
    static fn() => EvStat::createStopped($invalid, [], $callback),
    static fn() => EvStat::createStopped($stringable, 1, $callback, priority: 2.3),
    static fn() => new EvStat($invalid, [], $callback),
    static fn() => $loop->stat($invalid, [], $callback),
    static fn() => $stat->set($invalid, []),
] as $call) {
    try {
        $call();
    } catch (ValueError $error) {
        echo $error->getMessage(), "\n";
        var_dump($error->getTrace()[0]['args'][0] === $invalid);
    }
}
var_dump($stat->path === __FILE__);

foreach ([
    static fn() => EvEmbed::createStopped([], $callback, null, 2.3),
    static fn() => $loop->embed([], $callback, null, 2.3),
    static fn() => new EvEmbed([], $callback, null, 2.3),
] as $call) {
    try {
        $call();
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

set_error_handler(static function (int $level, string $message): bool {
    echo $level === E_DEPRECATED ? "coercing priority\n" : "$message\n";
    return true;
});
var_dump(EvEmbed::createStopped($loop, $callback, null, 2.3));
restore_error_handler();
?>
"#,
    )
    .with_script()
    .phpt(&["zend.exception_ignore_args=0"])
    .check(
        r#"EvStat::createStopped(): Argument #1 ($path) must not contain any null bytes
bool(true)
coercing path
EvStat::createStopped(): Argument #1 ($path) must not contain any null bytes
bool(true)
EvStat::__construct(): Argument #1 ($path) must not contain any null bytes
bool(true)
EvLoop::stat(): Argument #1 ($path) must not contain any null bytes
bool(true)
EvStat::set(): Argument #1 ($path) must not contain any null bytes
bool(true)
bool(true)
EvEmbed::createStopped(): Argument #1 ($other) must be of type EvLoop, array given
EvLoop::embed(): Argument #1 must be of type EvLoop, array given
EvEmbed::__construct(): Argument #1 ($other) must be of type EvLoop, array given
coercing priority
EvEmbed::createStopped(): Passed loop is not embeddable. Check out your backends.
NULL
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_callback_reconstruction() {
    super::Case::new("ev/watcher_callback_reconstruction.php", r#"<?php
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
"#)
        .phpt(&[])
        .check(r#"queued callback sees replacement
replacement callback sees replacement
rebuild retry
replacement retry policy sees replacement
restart retry
replacement retry policy sees replacement
dispatch replacement
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[cfg(target_os = "macos")]
#[test]
fn watcher_indirect_cast() {
    super::Case::new(
        "ev/watcher_indirect_cast.php",
        r#"<?php
class StatusRetry extends EvTimer {
    public $status = 3;
    public string $label { get => 'retry'; }
}
$timer = new StatusRetry(60, 2, static function (): void {});
$timer->stop();
foreach ($timer as $name => $value) {
    if ($name === 'status' && gettype($value) === 'unknown type') {
        var_dump((int) $value);
        $timer->status = 'pending';
        var_dump((int) $value, (string) $value);
        $timer->status = str_repeat('job', 2);
        var_dump((int) $value);
    }
}
"#,
    )
    .phpt(&[])
    .check(
        b"int(4)\nint(6)\nstring(14) \"Resource id #6\"\nint(262)\n",
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_indirect_properties() {
    super::Case::new(
        "ev/watcher_indirect_properties.php",
        r#"<?php
#[AllowDynamicProperties]
class QueuedRetry extends EvTimer {
    public int $attempt = 1;
    protected string $queue = 'jobs';
    public int $lastStatus;
    public string $label = 'retry' { &get { return $this->label; } }

    public function inspectQueue(): void {
        foreach ($this as $name => $value) {
            echo json_encode($name), ' ';
            var_dump($value);
            if ($name === 'attempt' && gettype($value) === 'unknown type') {
                var_dump(get_debug_type($value), (bool) $value);
                var_dump(json_encode($value), json_last_error_msg(), serialize($value));
            }
        }
    }
}

$timer = new QueuedRetry(60, 2, static function (): void {}, 'job', 1);
$timer->stop();
$timer->set(8, 2);
$timer->bucket = 'ready';
$timer->inspectQueue();

foreach ($timer as $name => &$value) {
    if ($name === 'attempt') {
        $value = gettype($value) === 'unknown type' ? 6 : 4;
    }
}
unset($value);
var_dump($timer->attempt, ((array) $timer)['attempt']);
foreach ($timer as $name => $value) {
    if ($name === 'attempt') {
        var_dump($value);
    }
}

"#,
    )
    .phpt(&[])
    .check(
        r#""is_active" NULL
"data" NULL
"is_pending" NULL
"priority" NULL
"repeat" NULL
"remaining" NULL
"attempt" int(1)
"queue" string(4) "jobs"
"label" string(5) "retry"
"is_active" bool(false)
"data" string(3) "job"
"is_pending" bool(false)
"priority" int(1)
"repeat" float(2)
"remaining" float(8)
"attempt" UNKNOWN:0
string(7) "unknown"
bool(false)
bool(false)
string(21) "Type is not supported"
string(4) "i:0;"
"\u0000*\u0000queue" UNKNOWN:0
"lastStatus" UNKNOWN:0
"label" UNKNOWN:0
"bucket" string(5) "ready"
int(4)
int(6)
int(4)
int(6)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_iteration_reassignment() {
    super::Case::new(
        "ev/watcher_iteration_reassignment.php",
        r#"<?php
class RetryTimer extends EvTimer {
    public int $attempt = 0 { &get { return $this->attempt; } }
}

class BackoffTimer extends RetryTimer {
    public string $label { get => 'queued'; }
}

$callback = static function (RetryTimer $timer): void {
    echo $timer->data, ' attempt ', $timer->attempt, "\n";
};
$first = new RetryTimer(60, 0, $callback, 'first');
$second = new RetryTimer(60, 0, $callback, 'second');
$first->stop();
$second->stop();

$marker = new stdClass();
$current = $first;
$queued =& $current;
foreach ($current as $name => &$value) {
    if ($current === $first) {
        $queued = $second;
        $during = new stdClass();
        echo 'iterator handles ', spl_object_id($during) - spl_object_id($marker) - 1, "\n";
    }
    if ($name === 'attempt' && is_int($value)) {
        ++$value;
    }
    if ($name === 'data' && is_string($value)) {
        echo 'inspected ', $value, "\n";
    }
}
unset($value);

$released = new stdClass();
echo 'released handle ', spl_object_id($released) - spl_object_id($marker), "\n";
echo 'queued ', $current->data, "\n";
foreach ([$first, $second] as $retry) {
    $retry->set(0, 0);
    $retry->start();
    Ev::run();
}

$plain = EvTimer::createStopped(60, 0, $callback, 'plain');
$backoff = new BackoffTimer(60, 0, $callback, 'backoff');
$backoff->stop();
$current = $plain;
foreach ($current as $name => &$value) {
    if ($current === $plain) {
        $queued = $backoff;
    }
    if ($name === 'attempt') {
        ++$value;
    }
    if ($name === 'data') {
        echo 'inspected ', $value, "\n";
    }
}
unset($value);
$backoff->set(0, 0);
$backoff->start();
Ev::run();
"#,
    )
    .phpt(&[])
    .check(
        r#"iterator handles 1
inspected first
released handle 1
queued second
first attempt 1
second attempt 0
inspected backoff
backoff attempt 1
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_object_interfaces() {
    super::Case::new("ev/watcher_object_interfaces.php", r#"<?php
class TaskTimer extends EvTimer {
    public $data = 'declared';
    public $repeat = 'declared repeat';
    protected $secret = 'hidden';
    public $label = 'job';

    public function visibleProperties(): array {
        return get_object_vars($this);
    }
}

$timer = new TaskTimer(60, 2, static function (): void {}, 'live', 1);
$timer->stop();
$timer->set(8, 2);
$repeat = new ReflectionProperty($timer, 'repeat');
var_dump($repeat->getRawValue($timer));
$repeat->setRawValue($timer, 3.0);
var_dump($timer->repeat, $repeat->getRawValue($timer));

$mangled = get_mangled_object_vars($timer);
var_dump($mangled['repeat'], $mangled["\0*\0secret"]);
echo json_encode(get_object_vars($timer)), "\n";
echo json_encode($timer->visibleProperties()), "\n";
echo json_encode($timer), "\n";

$iterated = [];
foreach ($timer as $name => $value) {
    $iterated[$name] = $value;
}
echo json_encode($iterated), "\n";

foreach ($timer as $name => &$value) {
    if ($name === 'data' || $name === 'label') {
        $value = 'edited';
    }
}
unset($value);
var_dump($timer->data, $timer->label);

$alias =& $timer->data;
foreach ($timer as $name => &$value) {
    if ($name === 'data') {
        $value = 'aliased';
    }
}
unset($value);
var_dump($alias, $timer->data);

try {
    $repeat->setRawValueWithoutLazyInitialization($timer, 4.0);
} catch (ReflectionException $error) {
    echo $error->getMessage(), "\n";
}

$left = EvTimer::createStopped(0, 0, static function (): void {}, 'same');
$right = EvTimer::createStopped(0, 0, static function (): void {}, 'same');
get_object_vars($right);
foreach ($left as $key => &$value) {
    if ($key === 'data') {
        $value = 'snapshot';
        var_dump($left == $right);
    }
}
unset($value);
var_dump($left->data, $left == $right);
?>
"#)
        .phpt(&[])
        .check(r#"float(2)
float(3)
float(3)
float(3)
string(6) "hidden"
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"label":"job"}
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"secret":"hidden","label":"job"}
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"label":"job"}
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"label":"job"}
string(4) "live"
string(6) "edited"
string(7) "aliased"
string(7) "aliased"
Can not use setRawValueWithoutLazyInitialization on internal class TaskTimer
bool(false)
string(4) "same"
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_property_hooks() {
    super::Case::new("ev/watcher_property_hooks.php", r#"<?php
class RetryTimer extends EvTimer {
    public string $label { get => 'retry'; }
}

$timer = new RetryTimer(60, 2, static function (): void {}, 'job', 1);
$timer->stop();
$timer->set(8, 2);
echo json_encode($timer), "\n";
echo json_encode(get_object_vars($timer)), "\n";
echo json_encode((array) $timer), "\n";

// Changing the timer does not refresh the materialized property buckets.
$timer->set(9, 2);
echo json_encode($timer), "\n";
$vars = get_object_vars($timer);
var_dump(count($vars), $vars['remaining']);
unset($vars['remaining']);
var_dump(count($vars), $vars['remaining']);
echo var_export($timer, true), "\n";

// Iteration creates a new native view after its declared entries are prepared.
foreach ($timer as $name => $value) {
    echo "$name=", json_encode($value), "\n";
}
try {
    foreach ($timer as &$value) {
    }
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}

class PayloadTimer extends EvTimer {
    public $data { get => 'PHP getter'; }

    protected string $description {
        get {
            echo "protected getter\n";
            return 'payload timer';
        }
    }

    public function descriptionFromObjectVars(): string {
        return get_object_vars($this)['description'];
    }
}

$payloadTimer = new PayloadTimer(60, 0, static function (): void {}, 'native');
$payloadTimer->stop();
var_dump($payloadTimer->data);
$payload = &$payloadTimer->data;
$payload = 'reference';
var_dump($payloadTimer->data);
$replacement = 'replacement';
$payloadTimer->data = &$replacement;
$replacement = 'rebound';
var_dump($payload, $payloadTimer->data, get_object_vars($payloadTimer)['data']);
var_dump($payloadTimer->descriptionFromObjectVars());
try {
    unset($payloadTimer->data);
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
?>
"#)
        .phpt(&[])
        .check(r#"{"is_active":null,"data":null,"is_pending":null,"priority":null,"repeat":null,"remaining":null,"label":"retry"}
{"is_active":null,"data":null,"is_pending":null,"priority":null,"repeat":null,"remaining":null,"label":"retry"}
{"is_active":false,"data":"job","is_pending":false,"priority":1,"repeat":2,"remaining":8}
{"is_active":null,"data":null,"is_pending":null,"priority":null,"repeat":null,"remaining":null,"label":"retry","is_active":false,"data":"job","is_pending":false,"priority":1,"repeat":2,"remaining":8}
int(13)
float(8)
int(12)
NULL
\RetryTimer::__set_state(array(
   'is_active' => NULL,
   'data' => NULL,
   'is_pending' => NULL,
   'priority' => NULL,
   'repeat' => NULL,
   'remaining' => NULL,
   'label' => 'retry',
   'is_active' => false,
   'data' => 'job',
   'is_pending' => false,
   'priority' => 1,
   'repeat' => 2.0,
   'remaining' => 8.0,
))
is_active=null
data=null
is_pending=null
priority=null
repeat=null
remaining=null
label="retry"
is_active=false
data="job"
is_pending=false
priority=1
repeat=2
remaining=9
Cannot create reference to property RetryTimer::$label
string(6) "native"
string(9) "reference"
string(9) "reference"
string(7) "rebound"
string(7) "rebound"
protected getter
string(13) "payload timer"
Cannot unset hooked property PayloadTimer::$data
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_rebuild_during_cleanup() {
    super::Case::new("ev/watcher_rebuild_during_cleanup.php", r#"<?php
final class JobData {
    public function __construct(private string $name) {}

    public function __destruct() {
        echo 'dispose ', $this->name, " data\n";
    }
}

final class TimerCleanup {
    public WeakReference $watcher;

    public function __construct(private bool $assign = false) {}

    public function __invoke(): void {
        echo "unexpected old timer callback\n";
    }

    public function __destruct() {
        $timer = $this->watcher->get();
        if ($this->assign) {
            $timer->data = new JobData('temporary');
            echo "callback cleanup returned\n";
            return;
        }
        printf("old timer active=%d data=%d\n", $timer->is_active, $timer->data instanceof JobData);
        self::rebuild($timer);
    }

    public static function rebuild(EvTimer $timer): void {
        $timer->__construct(0, 0, static function (EvTimer $timer): void {
            echo 'new timer callback ', $timer->data, "\n";
        }, 'replacement');
        $GLOBALS['survivor'] = $timer;
    }
}

final class TimerDataReload {
    public WeakReference $watcher;

    public function __destruct() {
        $timer = $this->watcher->get();
        printf("retiring data=%d\n", $timer->data === $this);
        TimerCleanup::rebuild($timer);
    }
}

final class PeriodicCallback {
    public function __invoke(): void {
        echo "unexpected old periodic callback\n";
    }

    public function __destruct() {
        echo "dispose periodic callback\n";
    }
}

final class PeriodicCleanup {
    public WeakReference $watcher;

    public function __invoke(EvPeriodic $watcher, float $now): float {
        return $now + 60;
    }

    public function __destruct() {
        $periodic = $this->watcher->get();
        printf("old periodic active=%d data=%d\n", $periodic->is_active, $periodic->data instanceof JobData);
        $periodic->__construct(0, 0, null, static function (EvPeriodic $periodic): void {
            echo 'new periodic callback ', $periodic->data, "\n";
            $periodic->stop();
        }, 'replacement');
        $GLOBALS['survivor'] = $periodic;
    }
}

function dispatchReplacement(): void {
    $watcher = $GLOBALS['survivor'];
    printf("replacement active=%d data=%s\n", $watcher->is_active, $watcher->data);
    Ev::run(Ev::RUN_NOWAIT);
    unset($GLOBALS['survivor']);
}

$cleanup = new TimerCleanup();
$timer = new EvTimer(60, 0, $cleanup, new JobData('timer'));
$cleanup->watcher = WeakReference::create($timer);
unset($cleanup, $timer);
dispatchReplacement();

$cleanup = new PeriodicCleanup();
$periodic = new EvPeriodic(0, 0, $cleanup, new PeriodicCallback(), new JobData('periodic'));
$cleanup->watcher = WeakReference::create($periodic);
unset($cleanup, $periodic);
dispatchReplacement();

$data = new TimerDataReload();
$cleanup = new TimerCleanup(assign: true);
$timer = new EvTimer(60, 0, $cleanup, $data);
$cleanup->watcher = $data->watcher = WeakReference::create($timer);
unset($data, $cleanup, $timer);
dispatchReplacement();
echo "done\n";
?>
"#)
        .phpt(&[])
        .check(r#"old timer active=0 data=1
dispose timer data
replacement active=1 data=replacement
new timer callback replacement
old periodic active=1 data=1
dispose periodic callback
dispose periodic data
replacement active=1 data=replacement
new periodic callback replacement
retiring data=1
callback cleanup returned
dispose temporary data
replacement active=1 data=replacement
new timer callback replacement
done
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_reconstruction() {
    super::Case::new(
        "ev/watcher_reconstruction.php",
        r#"<?php
$timer = new EvTimer(0, 0, static function (EvTimer $watcher, int $events): void {
    printf("old job event=%d data=%s\n", $events, $watcher->data);
}, 'old', 1);
$oldData =& $timer->data;

$timer->__construct(0, 0, static function (EvTimer $watcher, int $events): void {
    printf("new job event=%d data=%s\n", $events, $watcher->data);
}, 'new', -1);
printf("previous=%s current=%s priority=%d\n", $oldData, $timer->data, $timer->priority);

Ev::run(Ev::RUN_NOWAIT);
var_dump($timer->is_active);

$periodic = new EvPeriodic(0, 0, static function (EvPeriodic $watcher, float $now): float {
    echo "old schedule\n";
    return $now + .001;
}, static function (): void {
    echo "old periodic task\n";
});
$periodic->__construct(0, 0, static function (EvPeriodic $watcher, float $now): float {
    echo "new schedule\n";
    return $now + 60;
}, static function (): void {
    echo "new periodic task\n";
});
Ev::sleep(.02);
Ev::run(Ev::RUN_NOWAIT);
?>
"#,
    )
    .phpt(&[])
    .check(
        r#"previous=old current=new priority=-1
old job event=256 data=new
new job event=256 data=new
bool(false)
old schedule
new schedule
new schedule
old periodic task
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_release() {
    super::Case::new(
        "ev/watcher_release.php",
        r#"<?php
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
"#,
    )
    .phpt(&[])
    .check(
        b"release replacement\nrun queue\nflush queued job\nfinished\nrelease queued\n",
        0,
    );
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_state() {
    super::Case::new("ev/watcher_state.php", r#"<?php
class Job {
    public function watcher(): EvTimer {
        return EvTimer::createStopped(2., .5, [$this, 'handle'], ['name' => 'work'], -9);
    }

    private function handle(EvTimer $watcher, int $events): void {
        printf("%s %d\n", $watcher->data['name'], $events);
    }
}
$timer = (new Job())->watcher();
var_dump($timer->is_active, $timer->priority);
unset($timer->data);
$timer->data['name'] .= 'er';
$timer->start();
var_dump($timer->is_active, $timer->priority);
$timer->stop();
$timer->feed(Ev::CUSTOM);
$timer->feed(Ev::TIMER);
var_dump($timer->is_pending, $timer->clear(), $timer->is_pending);
$timer->invoke(Ev::CUSTOM);
?>
"#)
        .phpt(&[])
        .check(b"bool(false)\nint(-2)\nbool(true)\nint(-2)\nbool(true)\nint(16777472)\nbool(false)\nworker 16777216\n", 0);
}

#[cfg(feature = "ext-ev")]
#[test]
fn watcher_teardown_order() {
    super::Case::new("ev/watcher_teardown_order.php", r#"<?php
class RetryCleanup {
    public function __construct(private string $name) {}
    public function __invoke(EvWatcher $watcher, float $now): float {
        return $now + 60.0;
    }
    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

class RetryTimer extends EvTimer {
    public static ?self $saved = null;
    public function __destruct() {
        echo "timer destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
        self::$saved = $this;
    }
}

class RetryPeriodic extends EvPeriodic {
    public function __destruct() {
        echo "periodic destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
    }
}

class QueueFile extends EvStat {
    public function __destruct() {
        echo "stat destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
    }
}

$timer = new RetryTimer(60.0, 0.0, new RetryCleanup('timer callback'), new RetryCleanup('timer data'));
$timer->feed(Ev::CUSTOM);
var_dump($timer->is_active, $timer->is_pending);
unset($timer);
echo "saved\n";
var_dump(RetryTimer::$saved->is_active, RetryTimer::$saved->data);
RetryTimer::$saved = null;

$periodic = new RetryPeriodic(0.0, 0.0, new RetryCleanup('scheduler'), new RetryCleanup('periodic callback'), new RetryCleanup('periodic data'));
unset($periodic);

$path = tempnam(sys_get_temp_dir(), 'ev-queue-');
$stat = new QueueFile($path, 1.0, new RetryCleanup('file callback'), new RetryCleanup('file data'));
$stat->feed(Ev::CUSTOM);
unset($stat);
unlink($path);

Ev::run(Ev::RUN_NOWAIT);
echo "done\n";
"#)
        .phpt(&[])
        .check(r#"bool(true)
bool(true)
release timer callback
release timer data
timer destructor
bool(false)
bool(false)
NULL
saved
bool(false)
NULL
release scheduler
release periodic callback
release periodic data
periodic destructor
bool(false)
bool(false)
NULL
release file callback
release file data
stat destructor
bool(false)
bool(false)
NULL
done
"#.as_bytes(), 0);
}
