--TEST--
EvPeriodic clamps past timestamps and preserves unordered scheduler results
--EXTENSIONS--
ev
--FILE--
<?php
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
--EXPECT--
bool(true)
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
