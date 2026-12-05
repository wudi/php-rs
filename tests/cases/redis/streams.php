<?php
// requires: redis
function exerciseStreams(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $key = '{streams}:one';
    $second = '{streams}:two';
    $r->del($key, $second);
    var_dump($r->xadd($key, '1-0', ['binary' => "a\0b", 'array' => [1, 2]]));
    var_dump($r->xadd($key, '2-0', ['field' => null]), $r->xadd($second, '1-0', ['n' => 1]));
    var_dump($r->xrange($key, '-', '+'), $r->xrevrange($key, '+', '-', 1));
    var_dump($r->xread([$key => '1-0', $second => '0-0']));
    var_dump($r->xread([$key => '2-0']));
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, true);
    var_dump($r->xread([$key => '2-0']));
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, false);

    var_dump($r->xgroup('CREATE', $key, 'group', '0'));
    var_dump($r->xreadgroup('group', 'one', [$key => '>'], 2));
    var_dump($r->xreadgroup('group', 'one', [$key => '>'], null, null));
    var_dump($r->xpending($key, 'group')[0]);
    var_dump($r->xclaim($key, 'group', 'two', 0, ['1-0'], []));
    var_dump($r->xautoclaim($key, 'group', 'three', 0, '0-0', 10, true));
    var_dump($r->xack($key, 'group', ['1-0']), $r->xdel($key, ['2-0']));
    var_dump($r->xreadgroup('group', 'three', [$key => '0-0'], 2));
    $info = $r->xinfo('STREAM', $key);
    var_dump($info['length'], $info['last-generated-id'], $info['groups']);
    var_dump($r->xtrim($key, 0), $r->xlen($key));
    var_dump($r->xgroup('DESTROY', $key, 'group'));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->xread([$key => '0-0', '{other}:two' => '0-0']));
    }
    var_dump($r->del($key, $second));
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exerciseStreams($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseStreams(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
