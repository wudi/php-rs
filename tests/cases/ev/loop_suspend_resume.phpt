--TEST--
Ev resumes a task queue with its pending events, adjusted relative timers and absolute deadlines
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
default loop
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
