--TEST--
Ev object construction, reflection and debug inspection follow the native lifecycle
--EXTENSIONS--
ev
--FILE--
<?php
class Observer extends EvWatcher {
    public string $label = 'observer';
}
$observer = new Observer();
ob_start();
var_dump($observer);
echo preg_replace('/#\d+/', '#id', ob_get_clean());
var_dump(get_object_vars($observer));

foreach ([Ev::class, EvLoop::class, EvTimer::class] as $class) {
    try {
        $value = (new ReflectionClass($class))->newInstanceWithoutConstructor();
        echo get_class($value), "\n";
    } catch (ReflectionException $error) {
        echo $error->getMessage(), "\n";
    }
}
$loop = new EvLoop(data: 'old');
$data =& $loop->data;
$loop->__construct(data: 'new', io_interval: .25, timeout_interval: .5);
var_dump($data, $loop->data, $loop->is_default_loop, $loop->io_interval, $loop->timeout_interval);
?>
--EXPECT--
object(Observer)#id (0) {
}
array(5) {
  ["is_active"]=>
  NULL
  ["data"]=>
  NULL
  ["is_pending"]=>
  NULL
  ["priority"]=>
  NULL
  ["label"]=>
  string(8) "observer"
}
Class Ev is an internal class marked as final that cannot be instantiated without invoking its constructor
Class EvLoop is an internal class marked as final that cannot be instantiated without invoking its constructor
EvTimer
string(3) "old"
string(3) "new"
bool(false)
float(0.25)
float(0.5)
