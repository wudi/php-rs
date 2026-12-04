--TEST--
Ev releases pending timers, signal registrations and loop data between HTTP requests
--EXTENSIONS--
ev
pcntl
--SKIPIF--
<?php
if (!function_exists('proc_open')) die('skip proc_open is required');
$backends = Ev::BACKEND_POLL | Ev::BACKEND_SELECT;
if ((Ev::supportedBackends() & $backends) !== $backends) die('skip poll and select are required');
?>
--FILE--
<?php
$root = sys_get_temp_dir() . '/ev-http-' . bin2hex(random_bytes(8));
mkdir($root, 0700);
$server = null;
try {
    file_put_contents($root . '/index.php', <<<'PHP'
<?php
class QueueConfig {
    public function __construct(private string $job) {}
    public function __destruct() { echo "release $this->job\n"; }
}

$job = $_GET['job'];
putenv('LIBEV_FLAGS=' . ($job === 'hold' ? Ev::BACKEND_POLL : Ev::BACKEND_SELECT));
$loop = EvLoop::defaultLoop();
printf("%s backend=%d fresh=%d iteration=%d depth=%d pending=%d\n", $job, $loop->backend, $loop->data === null,
    $loop->iteration, $loop->depth, $loop->pending);
$loop->data = new QueueConfig($job);
register_shutdown_function(static function () use ($job): void {
    echo "shutdown $job\n";
});

if ($job === 'hold') {
    $timer = $loop->timer(60, 0, static function (): void { echo "unexpected timer\n"; });
    $timer->feed(Ev::CUSTOM);
    $signal = new EvSignal(SIGUSR1, static function (): void { echo "unexpected signal\n"; });
    Ev::feedSignalEvent(SIGUSR1);
    printf("queued=%d\n", $loop->pending);
} else {
    $signal = new EvSignal(SIGUSR1, static function (EvSignal $signal, int $events): void {
        echo "signal $events\n";
        $signal->stop();
    });
    $timer = $loop->timer(0, 0, static function (EvTimer $timer, int $events): void {
        echo "timer $events\n";
    });
    Ev::feedSignalEvent(SIGUSR1);
    $loop->run(Ev::RUN_NOWAIT);
    printf("active=%d:%d\n", $timer->is_active, $signal->is_active);
}
PHP);

    $executable = getenv('TEST_PHP_EXECUTABLE') ?: PHP_BINARY;
    putenv('PHP_CLI_SERVER_WORKERS');
    $server = proc_open([$executable, '-n', '-S', '127.0.0.1:0', '-t', $root], [
        0 => ['file', '/dev/null', 'r'],
        1 => ['file', '/dev/null', 'w'],
        2 => ['pipe', 'w'],
    ], $pipes);
    if ($server === false) {
        throw new RuntimeException('failed to start the CLI server');
    }
    $read = [$pipes[2]];
    $write = $except = [];
    if (stream_select($read, $write, $except, 3) !== 1 ||
        !preg_match('~\(http://(127\.0\.0\.1:[0-9]+)\) started~', fgets($pipes[2]), $startup)) {
        throw new RuntimeException('the CLI server did not report its bound address');
    }

    $context = stream_context_create(['http' => ['timeout' => 3, 'protocol_version' => 1.0]]);
    foreach (['hold', 'run', 'hold', 'run'] as $job) {
        $body = file_get_contents('http://' . $startup[1] . '/index.php?job=' . $job, false, $context);
        if ($body === false) {
            throw new RuntimeException('failed to read the HTTP response');
        }
        echo $body;
    }
} finally {
    if (is_resource($server)) {
        proc_terminate($server);
        fclose($pipes[2]);
        proc_close($server);
    }
    unlink($root . '/index.php');
    rmdir($root);
}
--EXPECT--
hold backend=2 fresh=1 iteration=0 depth=0 pending=0
queued=2
shutdown hold
release hold
run backend=1 fresh=1 iteration=0 depth=0 pending=0
signal 1024
timer 256
active=0:0
shutdown run
release run
hold backend=2 fresh=1 iteration=1 depth=0 pending=0
queued=2
shutdown hold
release hold
run backend=1 fresh=1 iteration=1 depth=0 pending=0
signal 1024
timer 256
active=0:0
shutdown run
release run
