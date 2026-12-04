--TEST--
Ev garbage collection sees declared job properties and hides native callback and data edges
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
collect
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
