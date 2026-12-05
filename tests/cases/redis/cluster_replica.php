<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_REPLICA_CLUSTER_PORT');
if ($port === false) {
    exit;
}

function connectNode(array $node): Redis {
    $connection = new Redis();
    $connection->connect($node[0], $node[1]);
    return $connection;
}

function getCalls(Redis $node): int {
    preg_match('/^cmdstat_get:calls=(\d+)/m', $node->rawCommand('INFO', 'commandstats'), $matches);
    return (int) ($matches[1] ?? 0);
}

$host = '127.0.0.1';
$seed = connectNode([$host, (int) $port]);
$key = 'php-rs:{replica}:key';
$slot = $seed->rawCommand('CLUSTER', 'KEYSLOT', $key);
foreach ($seed->rawCommand('CLUSTER', 'SLOTS') as $range) {
    if ($range[0] <= $slot && $slot <= $range[1] && isset($range[3])) {
        $primary = connectNode($range[2]);
        $replica = connectNode($range[3]);
        break;
    }
}
if (!isset($replica)) {
    throw new RuntimeException('Test slot requires a replica');
}

$primary->set($key, "binary\0value");
if ($primary->rawCommand('WAIT', 1, 2000) < 1) {
    throw new RuntimeException('Replica did not acknowledge the test write');
}
$cluster = new RedisCluster(null, ["$host:$port"], 1.0, 2.5);
var_dump($cluster->getOption(Redis::OPT_READ_TIMEOUT));
var_dump($cluster->setOption(Redis::OPT_READ_TIMEOUT, 1.5), $cluster->getOption(Redis::OPT_READ_TIMEOUT));
$option = RedisCluster::OPT_SLAVE_FAILOVER;
var_dump($cluster->getOption($option), $cluster->setOption($option, 4), $cluster->getOption($option));
foreach ([RedisCluster::FAILOVER_NONE, RedisCluster::FAILOVER_ERROR, RedisCluster::FAILOVER_DISTRIBUTE_SLAVES] as $mode) {
    var_dump($cluster->setOption($option, $mode), $cluster->getOption($option));
    $primaryBefore = getCalls($primary);
    $replicaBefore = getCalls($replica);
    var_dump($cluster->get($key) === "binary\0value");
    var_dump(getCalls($primary) - $primaryBefore, getCalls($replica) - $replicaBefore);
}

$primaryBefore = getCalls($primary);
$replicaBefore = getCalls($replica);
$cluster->multi()->get($key);
var_dump($cluster->getMode(), $cluster->exec(), $cluster->getMode());
var_dump(getCalls($primary) - $primaryBefore, getCalls($replica) - $replicaBefore);

var_dump($cluster->setOption($option, RedisCluster::FAILOVER_DISTRIBUTE));
for ($i = 0; $i < 16; $i++) {
    if ($cluster->get($key) !== "binary\0value") {
        throw new RuntimeException('Distributed read lost the test value');
    }
}
var_dump($cluster->del($key));
