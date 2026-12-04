--TEST--
Ev dispatches fork, prepare and check phases around a polling iteration
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
fork 131072
prepare 16384
check 32768
iteration 1 pending 0
