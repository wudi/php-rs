<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_VECTOR_PORT');
if ($port === false) {
    exit;
}

$r = new Redis();
$r->connect('127.0.0.1', (int) $port);
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$key = '{vector}:items';
$r->del($key);
var_dump($r->vadd($key, [1, 0], 'first', ['NOQUANT', 'SETATTR' => ['category' => 'first']]));
var_dump($r->vadd($key, [0, 1], 'second', ['VALUES', 'NOQUANT']));
var_dump($r->vcard($key), $r->vdim($key), $r->vismember($key, 'first'), $r->vismember($key, 'missing'));
$info = $r->vinfo($key);
var_dump($info['quant-type'], $info['vector-dim'], $info['attributes-count']);
var_dump($r->vemb($key, 'first'), $r->vsim($key, [1, 0], ['WITHSCORES', 'COUNT' => 1]));
var_dump($r->vgetattr($key, 'first'), $r->vsetattr($key, 'second', ['category' => 'second']));
var_dump($r->vgetattr($key, 'second', true), $r->vsim($key, 'first', ['COUNT' => 1, 'ELE']));
$range = $r->rawCommand('COMMAND', 'INFO', 'VRANGE');
if (!empty($range[0])) {
    var_dump($r->vrange($key, '-', '+', 1));
}
var_dump($r->vrem($key, 'first'), $r->vrandmember($key), $r->vrandmember($key, 1));
$links = $r->vlinks($key, 'second');
var_dump(is_array($links) && $links !== [] && array_unique(array_map('count', $links)) === [0]);
var_dump($r->del($key));
