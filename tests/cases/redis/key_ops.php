<?php
// requires: redis
function exerciseKeyOps(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $first = '{keyops}:first';
    $second = '{keyops}:second';
    $destination = '{keyops}:destination';
    $r->del($first, $second, $destination);
    $r->set($first, 'narrow');
    $r->set($second, 'widearrow');
    var_dump($r->lcs($first, $second), $r->lcs($first, $second, ['LEN']));
    var_dump($r->lcs($first, $second, ['IDX', 'WITHMATCHLEN', 'MINMATCHLEN' => 2]));
    var_dump($r->copy($first, $second), $r->copy($first, $second, ['REPLACE' => true]), $r->get($second));
    $dump = $r->dump($first);
    var_dump($r->restore($destination, 0, $dump), $r->get($destination), $r->object('ENCODING', $first));
    var_dump($r->restore($destination, 0, $dump, ['REPLACE']));
    $r->set($first, "\xa0\x01");
    $r->set($second, "\x80\x01");
    var_dump($r->bitop('AND', $destination, $first, $second), bin2hex($r->get($destination)));
    var_dump($r->bitpos($first, true), $r->bitpos($first, true, 3, -1, true));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->copy($first, $second, ['DB' => 1]), @$r->lcs($first, '{other}:key'));
    }
    $r->del($first, $second, $destination);
    $r->sadd($first, 'one', 'two');
    $r->sadd($second, 'one', 'two', 'three');
    var_dump($r->sintercard([$first, $second]), $r->sintercard([$first, $second], 1));
    var_dump($r->sinterstore([$destination, $first, $second]), $r->scard($destination));
    $r->del($first, $second, $destination);
    $r->zadd($first, 1, 'shared');
    $r->zadd($second, 5, 'shared', 3, 'separate');
    var_dump($r->zintercard([$first, $second]), $r->del($first, $second));
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exerciseKeyOps($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseKeyOps(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
