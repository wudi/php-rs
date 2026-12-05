<?php
// requires: redis
function exerciseSortAndMetadata(Redis|RedisCluster $r): void {
    if ($r instanceof Redis) { $r->setOption(Redis::OPT_PREFIX, 'php-rs:'); }
    $list = '{sort-meta}:list';
    $hash = '{sort-meta}:hash';
    $source = '{sort-meta}:sorted';
    $destination = '{sort-meta}:destination';
    $r->del($list, $hash, $source, $destination);
    $r->rpush($list, '20', '1', '10', '3');
    var_dump($r->sort($list, ['sort' => 'DESC', 'limit' => [1, 2]]));
    var_dump($r->sort_ro($list, ['ALPHA' => true]));
    if ($r instanceof Redis) {
        var_dump(@$r->sortAscAlpha($list), $r->sort($list, ['GET' => '#']));
    } else {
        var_dump(@$r->sort($list, ['BY' => '*']), @$r->sort_ro($list, ['GET' => '#']));
    }
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $value = ["a\0b", 42];
    $r->set($destination, $value);
    var_dump($r->getWithMeta($destination), $r->getWithMeta('{sort-meta}:missing'));
    $r->hset($hash, 'field', $value);
    var_dump($r->hGetWithMeta($hash, 'field'), $r->hrandfield($hash), $r->hrandfield($hash, ['WITHVALUES']));
    $r->zadd($source, 1.5, 'member');
    var_dump($r->zrandmember($source), $r->zrandmember($source, ['COUNT' => 1, 'WITHSCORES' => true]));
    var_dump($r->zrangestore($destination, $source, 0, -1), $r->zrange($destination, 0, -1));
    $r->del($list, $hash, $source, $destination);
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exerciseSortAndMetadata($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseSortAndMetadata(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
