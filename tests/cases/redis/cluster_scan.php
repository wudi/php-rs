<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$r = new RedisCluster(null, ['127.0.0.1:' . $port]);
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$r->setOption(Redis::OPT_SCAN, Redis::SCAN_RETRY);
$r->setOption(Redis::OPT_SCAN, Redis::SCAN_PREFIX);
$hash = '{cluster-scan}:hash';
$set = '{cluster-scan}:set';
$sorted = '{cluster-scan}:sorted';
$r->del($hash, $set, $sorted);
$r->hset($hash, 'field', "a\0b");
$r->sadd($set, 'member');
$r->zadd($sorted, 1.5, 'score');

$cursor = null;
$found = [];
do {
    $found = array_merge($found, $r->scan($cursor, $hash, '{cluster-scan}:*', 1));
} while ($cursor !== 0);
sort($found);
var_dump($found, $r->scan($cursor, $hash, '{cluster-scan}:*'));

$r->setOption(Redis::OPT_SCAN, Redis::SCAN_NOPREFIX);
foreach (['hscan' => $hash, 'sscan' => $set, 'zscan' => $sorted] as $method => $key) {
    $cursor = null;
    var_dump($r->$method($key, $cursor), $cursor, $r->$method($key, $cursor));
}
$cursor = null;
var_dump($r->hscan('{cluster-scan}:missing', $cursor), $cursor);
try {
    $cursor = null;
    $r->hscan($set, $cursor);
} catch (RedisClusterException $e) {
    echo $e->getMessage(), "\n";
}
$r->multi();
try {
    $r->scan($cursor, $hash);
} catch (RedisClusterException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($r->discard(), $r->del($hash, $set, $sorted));
