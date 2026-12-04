--TEST--
EvWatcher preserves data, callback binding, priorities and pending event masks
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
bool(false)
int(-2)
bool(true)
int(-2)
bool(true)
int(16777472)
bool(false)
worker 16777216
