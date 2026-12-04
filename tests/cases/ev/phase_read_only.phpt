--TEST--
EvLoop phase factories expose their own classes and enforce read-only watcher state
--EXTENSIONS--
ev
--INI--
zend.exception_ignore_args=0
fatal_error_backtraces=1
--FILE--
<?php
$loop = new EvLoop();
$prepare = $loop->prepare(static function (EvWatcher $watcher, int $events): void {
    echo 'prepare event=', $events, "\n";
    $watcher->stop();
});
$loop->run(Ev::RUN_NOWAIT);
echo get_class($prepare), "\n";
echo get_class(EvPrepare::createStopped(static function (): void {})), "\n";
echo get_class($loop->fork(static function (): void {})), "\n";
echo get_class(EvFork::createStopped(static function (): void {})), "\n";
$active = new ReflectionProperty(EvWatcher::class, 'is_active');
$active->setRawValue($prepare, true);
--EXPECTF--
prepare event=16384
EvPrepare
EvPrepare
EvFork
EvFork

Fatal error: ReflectionProperty::setRawValue(): Cannot write property in %s on line %d
Stack trace:
#0 %s(%d): ReflectionProperty->setRawValue(Object(EvPrepare), true)
#1 {main}
