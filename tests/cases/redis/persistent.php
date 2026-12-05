<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

ini_set('redis.pconnect.pool_pattern', 'i');
ini_set('redis.pconnect.connection_limit', '1');
ini_set('redis.pconnect.pool_detect_dirty', '1');
ini_set('redis.pconnect.pool_poll_timeout', '1');

$open = static function (string $id) use ($port): Redis {
    $r = new Redis();
    $r->pconnect('127.0.0.1', (int) $port, 1, $id);
    return $r;
};

$r = $open('php-rs-pool-one');
$id = $r->client('ID');
try {
    $open('php-rs-pool-one');
} catch (RedisException $e) {
    var_dump($e->getMessage());
}
$other = $open('php-rs-pool-two');
var_dump($other->client('ID') !== $id);
unset($r);
$r = $open('php-rs-pool-one');
var_dump($r->client('ID') === $id, $r->close());
$r = $open('php-rs-pool-one');
var_dump($r->client('ID') !== $id);
