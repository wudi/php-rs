<?php
// requires: redis
function exercisePop(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $list = '{pops}:list';
    $destination = '{pops}:destination';
    $sorted = '{pops}:sorted';
    $r->del($list, $destination, $sorted);

    $r->rpush($list, ['binary' => "a\0b"], 'needle', 'tail', 'needle');
    var_dump($r->lpos($list, 'needle'), $r->lpos($list, 'needle', ['COUNT' => 0]));
    var_dump($r->lpos($list, 'needle', ['RANK' => -1, 'MAXLEN' => 1]));
    var_dump($r->blpop([$destination, $list], 0.1));
    var_dump($r->brpoplpush($list, $destination, -1), $r->brpop($destination, 0.1));
    var_dump($r->lmpop([$list], 'LEFT'), $r->blmpop(0.1, [$list], 'RIGHT', 2));

    $r->zadd($sorted, 1.5, 'low', 2.0, 'middle', 3.5, 'high', 5.0, 'last');
    var_dump($r->bzpopmin([$sorted], 0.1));
    var_dump($r->bzpopmax($sorted, 0.1));
    var_dump($r->zmpop([$sorted], 'MIN'), $r->bzmpop(0.1, [$sorted], 'MAX'));
    var_dump($r->blpop($list, 0.01), $r->lmpop([$list], 'LEFT'), $r->lpos($list, 'absent'));
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, true);
    var_dump($r->blpop($list, 0.01), $r->lmpop([$list], 'LEFT'), $r->lpos($list, 'absent'));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->blpop([$list, '{different}:list'], 0.1));
    }
    $r->del($list, $destination, $sorted);
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exercisePop($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exercisePop(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
