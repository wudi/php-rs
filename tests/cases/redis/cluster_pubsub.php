<?php
// requires: redis pcntl
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}
$cluster = fn() => new RedisCluster(null, ["127.0.0.1:$port"], 1, 1);
$channel = 'php-rs:cluster-subscription';
$pid = pcntl_fork();
if ($pid < 0) {
    exit(1);
}
if ($pid === 0) {
    $r = $cluster();
    for ($attempt = 0; $attempt < 200; $attempt++) {
        foreach ($r->_masters() as $node) {
            $count = $r->pubsub($node, 'NUMSUB', $channel)[1];
            if ($count === 1) {
                $r->publish($channel, "a\0b");
                exit(0);
            }
        }
        usleep(10000);
    }
    exit(1);
}
$r = $cluster();
var_dump($r->subscribe([$channel], static function (RedisCluster $r, string $channel, string $message): void {
    var_dump($channel, bin2hex($message), $r->unsubscribe([$channel]));
}));
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status), $r->ping($channel), @$r->unsubscribe([$channel]));
