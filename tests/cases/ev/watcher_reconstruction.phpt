--TEST--
EvTimer reconstruction exposes the new task and dispatches existing registrations
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
previous=old current=new priority=-1
old job event=256 data=new
new job event=256 data=new
bool(false)
old schedule
new schedule
new schedule
old periodic task
