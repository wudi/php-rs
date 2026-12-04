--TEST--
Ev keepalive updates loop polling for a stopped timer and a one-shot timer reset with again()
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
bool(true)
bool(true)
bool(false)
dispatch job
bool(true)
bool(false)
bool(true)
bool(false)
dispatch job
