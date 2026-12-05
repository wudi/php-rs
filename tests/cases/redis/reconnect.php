<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$host = '127.0.0.1';
$port = (int) $port;
$admin = new Redis(['host' => $host, 'port' => $port]);
$user = 'php-rs-reconnect';
$admin->acl('SETUSER', $user, 'reset', 'on', '>reconnect-pass', '~*', '+@all');
$read = new Redis([
    'host' => $host, 'port' => $port, 'auth' => [$user, 'reconnect-pass'], 'database' => 3,
    'maxRetries' => 1, 'backoff' => ['algorithm' => Redis::BACKOFF_ALGORITHM_CONSTANT, 'base' => 1, 'cap' => 1],
]);
$key = 'php-rs:reconnect';
var_dump($read->getOption(Redis::OPT_BACKOFF_BASE), $read->getOption(Redis::OPT_BACKOFF_CAP));
$read->set($key, 'database three');
$admin->rawCommand('CLIENT', 'KILL', 'ID', $read->client('ID'));
usleep(30000);
var_dump($read->get($key), $read->getDBNum(), $read->acl('WHOAMI'));
$read->del($key);
var_dump($read->reset(), $read->getDBNum(), $read->acl('WHOAMI'));

$read->setOption(Redis::OPT_MAX_RETRIES, 0);
$admin->rawCommand('CLIENT', 'KILL', 'ID', $read->client('ID'));
usleep(30000);
try {
    $read->ping();
} catch (RedisException $e) {
    echo $e->getMessage(), "\n";
}

$read = new Redis();
$read->connect($host, $port, 0, null, 3);
var_dump($read->getOption(Redis::OPT_BACKOFF_BASE), $read->getOption(Redis::OPT_BACKOFF_CAP));
$id = $read->client('ID');
$read->watch($key);
$admin->rawCommand('CLIENT', 'KILL', 'ID', $id);
usleep(30000);
try {
    $read->get($key);
} catch (RedisException $e) {
    echo $e->getMessage(), "\n";
}
$admin->acl('DELUSER', $user);
