--TEST--
Ev loop can dispatch a retried job after its first callback throws
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECTF--
attempt 1

Warning: EvLoop::run(): Stopping event loop because of uncaught exception in the callback in %s on line %d
caught job unavailable
attempt 2
run finished
