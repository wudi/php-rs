--TEST--
Ev serialization captures native loop and timer state
--EXTENSIONS--
ev
--FILE--
<?php
$loop = new EvLoop(data: 'state', io_interval: 0.25, timeout_interval: 0.5);
$timer = $loop->timer(60, 2, static function () {}, 'tick', 1);
$timer->stop();
$timer->set(3, 2);
$timer->feed(Ev::CUSTOM);
$loopWire = serialize($loop);
echo str_replace('s:7:"backend";i:' . $loop->backend . ';', 's:7:"backend";i:BACKEND;', $loopWire), "\n";
echo serialize($timer), "\n";
$timer->clear();
var_dump(str_contains(serialize($timer), 's:10:"is_pending";b:0;'));

class SleepTimer extends EvTimer {
    public function __sleep(): array {
        return ['remaining', 'repeat', 'data'];
    }
}
$child = new SleepTimer(60, 1, static function () {}, 'job');
$child->stop();
$child->set(7, 1);
echo serialize($child), "\n";
?>
--EXPECT--
O:6:"EvLoop":8:{s:4:"data";s:5:"state";s:7:"backend";i:BACKEND;s:15:"is_default_loop";b:0;s:9:"iteration";i:0;s:7:"pending";i:1;s:11:"io_interval";d:0.25;s:16:"timeout_interval";d:0.5;s:5:"depth";i:0;}
O:7:"EvTimer":6:{s:9:"is_active";b:0;s:4:"data";s:4:"tick";s:10:"is_pending";b:1;s:8:"priority";i:1;s:6:"repeat";d:2;s:9:"remaining";d:3;}
bool(true)
O:10:"SleepTimer":3:{s:9:"remaining";d:7;s:6:"repeat";d:1;s:4:"data";s:3:"job";}
