--TEST--
Ev watcher properties while native state is absent and after initialization
--EXTENSIONS--
ev
--FILE--
<?php
class DeferredTimer extends EvTimer {}
$timer = (new ReflectionClass(DeferredTimer::class))->newInstanceWithoutConstructor();
$timer->data = 'ignored';
$timer->repeat = 1.0;
$timer->priority = 1;
var_dump($timer->data, $timer->repeat, $timer->priority, $timer->is_active);
var_dump(isset($timer->data), empty($timer->repeat), property_exists($timer, 'remaining'));
var_dump($timer);

$restored = unserialize('O:7:"EvTimer":1:{s:4:"data";i:3;}');
var_dump($restored->data, isset($restored->data), ((array) $restored)['data']);

$timer->__construct(60, 1, static function () {}, 'armed');
var_dump($timer->data, $timer->repeat, $timer->is_active);
$timer->stop();
$data = null;
$timer->data =& $data;
var_dump($timer->data, isset($timer->data), empty($timer->data));
$data = 'updated';
var_dump($timer->data, isset($timer->data), empty($timer->data));

$embed = (new ReflectionClass(EvEmbed::class))->newInstanceWithoutConstructor();
var_dump(property_exists($embed, 'other'), $embed->other);
?>
--EXPECTF--
NULL
NULL
NULL
NULL
bool(false)
bool(true)
bool(true)
object(DeferredTimer)#%d (0) {
}
NULL
bool(false)
int(3)
string(5) "armed"
float(1)
bool(true)
NULL
bool(true)
bool(true)
string(7) "updated"
bool(true)
bool(false)
bool(true)
NULL
