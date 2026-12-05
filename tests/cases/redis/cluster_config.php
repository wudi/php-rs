<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$seed = '127.0.0.1:' . $port;
$control = new Redis(['port' => (int) $port]);
$slotsQueries = static function () use ($control): int {
    $stats = $control->info('commandstats')['cmdstat_cluster|slots'] ?? '';
    preg_match('/^calls=(\d+)/', $stats, $match);
    return (int) ($match[1] ?? 0);
};

ini_set('redis.clusters.seeds', 'php_rs[]=' . rawurlencode($seed));
ini_set('redis.clusters.timeout', 'php_rs=1.25');
ini_set('redis.clusters.read_timeout', 'php_rs=0.75');
ini_set('redis.clusters.persistent', 'php_rs=yes');
ini_set('redis.clusters.cache_slots', '1');
$before = $slotsQueries();
$a = new RedisCluster('php_rs');
$b = new RedisCluster(null, [$seed], 1, 1);
$left = $a->_masters();
$right = $b->_masters();
sort($left);
sort($right);
var_dump($a->getOption(Redis::OPT_READ_TIMEOUT), $left === $right);
var_dump($slotsQueries() - $before, $a->ping('php-rs-cache'), $b->ping('php-rs-cache'));
try {
    new RedisCluster('php_rs_missing');
} catch (RedisClusterException $e) {
    var_dump($e->getMessage());
}
