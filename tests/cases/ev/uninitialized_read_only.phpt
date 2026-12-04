--TEST--
Ev watcher read-only properties reject direct assignments before initialization
--EXTENSIONS--
ev
--FILE--
<?php
$timer = (new ReflectionClass(EvTimer::class))->newInstanceWithoutConstructor();
$timer->remaining = 1.0;
?>
--EXPECTF--
Fatal error: main(): Cannot write property in %s on line %d
