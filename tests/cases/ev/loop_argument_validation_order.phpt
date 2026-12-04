--TEST--
EvLoop validates and captures the native loop before parsing method arguments
--EXTENSIONS--
ev
--INI--
fatal_error_backtraces=0
--FILE--
<?php
$loop = new EvLoop(data: 'original');
$queued = $loop->timer(0, 0, static function (): void {
    echo "original queue\n";
});
$replacement = null;
set_error_handler(static function (int $level, string $message) use ($loop, &$replacement): bool {
    echo str_contains($message, 'loses precision') ? "coercing run flags\n" : $message . "\n";
    $loop->__construct(data: 'replacement');
    $replacement = $loop->timer(0, 0, static function (): void {
        echo "replacement queue\n";
    });
    return true;
});
$loop->run(.5);
restore_error_handler();
echo "first run returned\n";
$loop->run();

eval(<<<'PHP'
declare(strict_types=1);
try {
    $loop->run(.5);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
(new ReflectionMethod(EvLoop::class, 'run'))->invoke($loop, .5);
$callback = static function (): void {};
try {
    $loop->check($callback, null, .5);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
$check = (new ReflectionMethod(EvLoop::class, 'check'))->invoke($loop, $callback, null, .5);
var_dump($check->priority);
PHP);

$uninitialized = unserialize('O:6:"EvLoop":0:{}');
$uninitialized->backend(1);
?>
--EXPECTF--
coercing run flags
original queue
first run returned
replacement queue
EvLoop::run(): Argument #1 ($flags) must be of type int, float given

Deprecated: Implicit conversion from float 0.5 to int loses precision in %s on line %d
EvLoop::check(): Argument #3 must be of type int, float given

Deprecated: Implicit conversion from float 0.5 to int loses precision in %s on line %d
int(0)

Fatal error: EvLoop::backend(): Loop is not initialized in %s on line %d
