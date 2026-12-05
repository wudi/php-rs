<?php
// requires: redis pcntl
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$channel = 'php-rs:subscription';
$pid = pcntl_fork();
if ($pid < 0) {
    exit(1);
}
if ($pid === 0) {
    $r = new Redis(['port' => (int) $port]);
    for ($attempt = 0; $attempt < 200; $attempt++) {
        $count = $r->rawCommand('PUBSUB', 'NUMSUB', $channel)[1];
        if ($count === 1) {
            exit($r->publish($channel, "a\0b") === 1 ? 0 : 1);
        }
        usleep(10000);
    }
    exit(1);
}

$r = new Redis(['port' => (int) $port, 'readTimeout' => 3]);
var_dump($r->subscribe([$channel], static function (Redis $r, string $channel, string $message): void {
    var_dump($channel, bin2hex($message), $r->unsubscribe([$channel]));
}));
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status), $r->ping());
