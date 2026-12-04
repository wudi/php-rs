--TEST--
EvPeriodic reconfigures a reschedule callback across start and stop
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
original
bool(true)
replacement
bool(true)
bool(true)
bool(true)
