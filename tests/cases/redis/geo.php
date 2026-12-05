<?php
// requires: redis
function exerciseGeo(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $key = '{geo-fixture}:places';
    $destination = '{geo-fixture}:destination';
    $r->del($key, $destination);
    var_dump($r->geoadd($key, 0, 0, 'zero', 1, 1, 'one', ['NX']));
    var_dump($r->geoadd($key, 1, 1, 'zero', ['NX']));
    var_dump($r->geodist($key, 'zero', 'one', 'km'));
    var_dump($r->geohash($key, 'zero', 'one'));
    var_dump($r->geopos($key, 'one', 'missing'));
    var_dump($r->georadius_ro($key, 0, 0, 300, 'km', ['ASC', 'WITHDIST', 'COUNT' => 1]));
    var_dump($r->georadiusbymember_ro($key, 'zero', 50, 'km'));
    var_dump($r->geosearch($key, [0, 0], 300, 'km', ['ASC', 'WITHDIST', 'WITHHASH', 'WITHCOORD']));
    var_dump($r->geosearchstore($destination, $key, 'zero', [100, 100], 'km', ['STOREDIST']));
    var_dump($r->zrange($destination, 0, -1));
    var_dump(@$r->georadius($key, 0, 0, 300, 'km', ['COUNT' => 0]));
    var_dump(@$r->geosearch($key, 'zero', [1, 2, 3], 'km'));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->geosearchstore('{unrelated}:destination', $key, 'zero', 100, 'km'));
    }
    var_dump($r->del($key, $destination));
    var_dump($r->geohash($key, 'missing'));
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $redis = new Redis();
    $redis->connect('127.0.0.1', (int) $port);
    exerciseGeo($redis);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseGeo(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
