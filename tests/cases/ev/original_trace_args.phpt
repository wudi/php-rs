--TEST--
Ev traces retain the original scalar arguments during dispatch and validation
--EXTENSIONS--
ev
--INI--
zend.exception_ignore_args=0
fatal_error_backtraces=1
--FILE--
<?php
$task = new EvTimer(0, 0, static function (): void {
    $caller = debug_backtrace(0, 2)[1];
    var_dump($caller['args'][0]);
    throw new RuntimeException('task failed');
});
try {
    @Ev::run('1');
} catch (RuntimeException $error) {
    foreach ($error->getTrace() as $frame) {
        if (($frame['class'] ?? null) === Ev::class) {
            var_dump($frame['args'][0]);
        }
    }
}

try {
    EvTimer::createStopped(1, [], static function (): void {});
} catch (TypeError $error) {
    var_dump($error->getTrace()[0]['args'][0]);
}

$callback = static function (): void {};
try {
    EvFork::createStopped(callback: $callback);
} catch (ArgumentCountError $error) {
    $args = $error->getTrace()[0]['args'];
    var_dump(count($args), array_key_exists(0, $args) && $args[0] === null, ($args[1] ?? null) === $callback);
}

EvTimer::createStopped(1, -1, static function (): void {});
?>
--EXPECTF--
string(1) "1"
string(1) "1"
int(1)
int(2)
bool(true)
bool(true)

Fatal error: EvTimer::createStopped(): repeat value must be >= 0. in %s on line %d
Stack trace:
#0 %s(%d): EvTimer::createStopped(1, -1, Object(Closure))
#1 {main}
