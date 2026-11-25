<?php
// requires: session pcntl posix
// Session RSHUTDOWN runs after output-buffer teardown and pcntl cleanup.
// No random session id or filesystem is printed.
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
// SIGWINCH's default disposition ignores it, so the probe never terminates
// the test process when pcntl has already reset its handlers.
pcntl_signal(SIGWINCH, function () { echo "signal\n"; });
class ExtensionModuleSessionHandler implements SessionHandlerInterface {
    public function open(string $path, string $name): bool { echo "open\n"; return true; }
    public function close(): bool { echo "close\n"; return true; }
    public function read(string $id): string|false { echo "read\n"; return ''; }
    public function write(string $id, string $data): bool {
        echo "write:", $data, "\n";
        posix_kill(getmypid(), SIGWINCH);
        pcntl_signal_dispatch();
        return true;
    }
    public function destroy(string $id): bool { return true; }
    public function gc(int $lifetime): int|false { return 0; }
}
session_set_save_handler(new ExtensionModuleSessionHandler, false);
session_id('extension-lifecycle');
session_start();
$_SESSION['value'] = 42;
ob_start(function ($buffer) { return "buffer[" . $buffer . "]\n"; });
echo "body\n";
register_shutdown_function(function () {
    echo "user shutdown\n";
    $_SESSION['shutdown'] = true;
});
class ExtensionShutdownObject {
    public function __destruct() { echo "destructor\n"; }
}
$object = new ExtensionShutdownObject;
