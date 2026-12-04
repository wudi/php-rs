--TEST--
Ev::feedSignalEvent selects the default loop before argument validation and coercion
--EXTENSIONS--
ev
pcntl
--FILE--
<?php
putenv('LIBEV_FLAGS=' . Ev::BACKEND_POLL);
try {
    Ev::run([]);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

putenv('LIBEV_FLAGS=' . Ev::BACKEND_SELECT);
foreach ([[], [[]], [SIGUSR1, SIGUSR2]] as $arguments) {
    try {
        Ev::feedSignalEvent(...$arguments);
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

putenv('LIBEV_FLAGS=' . Ev::BACKEND_POLL);
$loop = EvLoop::defaultLoop(Ev::BACKEND_POLL, 'ignored');
var_dump($loop->backend() === Ev::BACKEND_SELECT, $loop->data);
$watcher = $loop->signal(SIGUSR1, static function (): void {});
set_error_handler(static function (int $level, string $message) use ($loop): bool {
    echo str_contains($message, 'loses precision') ? "coercing signal\n" : $message . "\n";
    $loop->__construct(Ev::BACKEND_POLL | Ev::FLAG_NOENV);
    return true;
});
Ev::feedSignalEvent(signum: SIGUSR1 + .5);
restore_error_handler();
var_dump($loop->backend() === Ev::BACKEND_POLL, $watcher->is_pending, $watcher->clear());
$watcher->stop();
?>
--EXPECT--
Ev::run(): Argument #1 ($flags) must be of type int, array given
Ev::feedSignalEvent() expects exactly 1 argument, 0 given
Ev::feedSignalEvent(): Argument #1 ($signum) must be of type int, array given
Ev::feedSignalEvent() expects exactly 1 argument, 2 given
bool(true)
NULL
coercing signal
bool(true)
bool(true)
int(1024)
