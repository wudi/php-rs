<?php
// requires: redis
function exerciseHashExpiry(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $key = '{hash-expiry}:data';
    $r->del($key);
    $deadline = time() + 3600;
    var_dump($r->hsetex($key, ['01' => "a\0b", 3 => ['list']], ['EXAT' => $deadline]));
    var_dump($r->hsetex($key, ['01' => 'ignored'], ['FNX']));
    var_dump($r->hexpiretime($key, ['01', 3, 'missing']) === [$deadline, $deadline, -2]);
    var_dump($r->hgetex($key, [3, '01', 'missing'], 'PERSIST'));
    var_dump($r->httl($key, ['01', 3, 'missing']));
    var_dump($r->hexpire($key, 3600, ['01', 'missing'], 'NX'));
    var_dump($r->hpexpireat($key, $deadline * 1000, [3]));
    var_dump($r->hpexpiretime($key, [3]) === [$deadline * 1000]);
    var_dump($r->hpersist($key, ['01', 3, 'missing']));
    var_dump($r->hgetdel($key, ['01', 'missing', 3]), @$r->httl($key, []));
    $r->del($key);
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $redis = new Redis();
    $redis->connect('127.0.0.1', (int) $port);
    exerciseHashExpiry($redis);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseHashExpiry(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
