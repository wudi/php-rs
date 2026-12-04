--TEST--
SPL rejects Ev monitors as object-backed arrays and leaves existing storage intact
--EXTENSIONS--
ev
spl
--FILE--
<?php
$timer = EvTimer::createStopped(30, 0, static function (): void {});
$loop = new EvLoop();
$queue = new ArrayObject(['pending' => 1]);
set_error_handler(static function (int $level, string $message): bool {
    return $level === E_DEPRECATED;
});
foreach ([
    static fn() => new ArrayObject($timer),
    static fn() => new ArrayIterator($loop),
    static fn() => $queue->exchangeArray($timer),
] as $action) {
    try {
        $action();
    } catch (InvalidArgumentException $error) {
        echo $error->getMessage(), "\n";
    }
}
restore_error_handler();
var_dump($queue->getArrayCopy());
?>
--EXPECT--
Overloaded object of type EvTimer is not compatible with ArrayObject
Overloaded object of type EvLoop is not compatible with ArrayIterator
Overloaded object of type EvTimer is not compatible with ArrayObject
array(1) {
  ["pending"]=>
  int(1)
}
