<?php
// GH-12504: fatal in an autoloader during session_start() still yields
// "Warning: Unknown: Failed to decode session object..." (bailout clears the
// active frame, so the docref is Unknown — not session_start()), then the
// shutdown function sees an empty $_SESSION. Force traces off: that is the
// mode where a wrong current_function_name() prefix used to leak.
ini_set('fatal_error_backtraces', '0');

class TestSessionHandler implements SessionHandlerInterface
{
    public function close(): bool
    {
        return true;
    }
    public function destroy(string $id): bool
    {
        return true;
    }
    public function gc(int $max_lifetime): int|false
    {
        return 0;
    }
    public function open(string $path, string $name): bool
    {
        return true;
    }
    public function read(string $id): string|false
    {
        return 'before|i:1234;test|O:4:"Test":0:{}after|i:5678;';
    }
    public function write($id, $data): bool
    {
        echo 'Write session:' . PHP_EOL;
        echo $data . PHP_EOL;
        return true;
    }
}

register_shutdown_function(function () {
    echo "In shutdown function\n";
    var_dump($_SESSION);
});

session_set_save_handler(new TestSessionHandler());

spl_autoload_register(function () {
    eval('class Test {public int $var = null;}');
    return true;
});

session_start();
