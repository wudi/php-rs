<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_SENTINEL_PORT');
if ($port === false) {
    exit;
}

$s = new RedisSentinel(['host' => '127.0.0.1', 'port' => (int) $port]);
$name = 'php-rs-redis';
var_dump($s->ping());
var_dump($s->getMasterAddrByName($name));
var_dump($s->master($name)['name']);
var_dump($s->masters()[0]['name']);
var_dump($s->sentinels($name), $s->slaves($name));
var_dump($s->ckquorum($name), strlen($s->myid()));
var_dump($s->getMasterAddrByName('missing'));

$observer = new Redis(['port' => (int) $port]);
$clientId = static function () use ($observer) {
    $clients = array_filter($observer->client('LIST'), static fn($client) => $client['cmd'] === 'ping');
    return array_column($clients, 'id')[0];
};
$open = static fn() => new RedisSentinel(['port' => (int) $port, 'persistent' => 'php-rs-sentinel']);
$persistent = $open();
var_dump($persistent->ping());
$id = $clientId();
unset($persistent);
$persistent = $open();
var_dump($persistent->ping(), $id === $clientId());
