--TEST--
Ev watcher subclasses expose native state through ordinary PHP object interfaces
--EXTENSIONS--
ev
--FILE--
<?php
class TaskTimer extends EvTimer {
    public $data = 'declared';
    public $repeat = 'declared repeat';
    protected $secret = 'hidden';
    public $label = 'job';

    public function visibleProperties(): array {
        return get_object_vars($this);
    }
}

$timer = new TaskTimer(60, 2, static function (): void {}, 'live', 1);
$timer->stop();
$timer->set(8, 2);
$repeat = new ReflectionProperty($timer, 'repeat');
var_dump($repeat->getRawValue($timer));
$repeat->setRawValue($timer, 3.0);
var_dump($timer->repeat, $repeat->getRawValue($timer));

$mangled = get_mangled_object_vars($timer);
var_dump($mangled['repeat'], $mangled["\0*\0secret"]);
echo json_encode(get_object_vars($timer)), "\n";
echo json_encode($timer->visibleProperties()), "\n";
echo json_encode($timer), "\n";

$iterated = [];
foreach ($timer as $name => $value) {
    $iterated[$name] = $value;
}
echo json_encode($iterated), "\n";

foreach ($timer as $name => &$value) {
    if ($name === 'data' || $name === 'label') {
        $value = 'edited';
    }
}
unset($value);
var_dump($timer->data, $timer->label);

$alias =& $timer->data;
foreach ($timer as $name => &$value) {
    if ($name === 'data') {
        $value = 'aliased';
    }
}
unset($value);
var_dump($alias, $timer->data);

try {
    $repeat->setRawValueWithoutLazyInitialization($timer, 4.0);
} catch (ReflectionException $error) {
    echo $error->getMessage(), "\n";
}

$left = EvTimer::createStopped(0, 0, static function (): void {}, 'same');
$right = EvTimer::createStopped(0, 0, static function (): void {}, 'same');
get_object_vars($right);
foreach ($left as $key => &$value) {
    if ($key === 'data') {
        $value = 'snapshot';
        var_dump($left == $right);
    }
}
unset($value);
var_dump($left->data, $left == $right);
?>
--EXPECT--
float(2)
float(3)
float(3)
float(3)
string(6) "hidden"
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"label":"job"}
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"secret":"hidden","label":"job"}
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"label":"job"}
{"is_active":false,"data":"live","is_pending":false,"priority":1,"repeat":3,"remaining":8,"label":"job"}
string(4) "live"
string(6) "edited"
string(7) "aliased"
string(7) "aliased"
Can not use setRawValueWithoutLazyInitialization on internal class TaskTimer
bool(false)
string(4) "same"
bool(true)
