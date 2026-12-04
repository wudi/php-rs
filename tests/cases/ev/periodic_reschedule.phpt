--TEST--
EvPeriodic schedules its next occurrence with a PHP rescheduler
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
event=512 schedules=2 future=1
