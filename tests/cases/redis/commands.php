<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis(['port' => (int) $port]);
$r->setOption(Redis::OPT_PREFIX, 'php-rs-commands:');
$r->del('hash', 'string', 'set', 'list', 'zset', 'zother', 'zunion');
var_dump(is_string($r->info('server')['redis_version']));
var_dump($r->command('info', 'get')[0][0]);
var_dump(array_keys($r->config('GET', 'maxmemory')));

$r->hSet('hash', 'one', "a\0b");
var_dump($r->hMget('hash', ['one', 'missing']));
var_dump($r->pipeline()->hMget('hash', ['one'])->hMget('hash', ['missing'])->exec());
$r->hMset('hash', ['array' => [], 'object' => new stdClass()]);
var_dump($r->hMget('hash', ['array', 'object']));
$r->clearLastError();
var_dump(@$r->expire('hash', 10, 'invalid'), $r->getLastError());
var_dump($r->set('string', 'temporary', [null, new stdClass(), 'EX' => 20]));
$r->set('string', 'hello');
var_dump($r->getEx('string', ['EX' => 20]), $r->ttl('string') > 0);
var_dump($r->bitcount('string', 0, 7, true));

var_dump($r->sAddArray('set', ['one', 'two']), $r->sMisMember('set', 'two', 'missing'));
$r->rPush('list', 'one', 'two', 'one');
var_dump($r->lRem('list', 'one'), $r->lRange('list', 0, -1));
$r->zAdd('zset', 1.5, 'one', 2.5, 'two');
var_dump($r->zRangeByScore('zset', '1', '3', ['withscores' => true, 'limit' => [1, 1]]));
$r->zAdd('zother', 1, 'one', 5, 'other');
var_dump($r->zUnionStore('zunion', ['zset', 'zother'], [2, 1], 'MAX'));
var_dump($r->zRange('zunion', 0, -1, true), $r->zPopMin('zset'), $r->zPopMax('zset'));
foreach ([false, true] as $nullMultibulk) {
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, $nullMultibulk);
    var_dump($r->rawCommand('GET', 'php-rs-commands:missing'));
    var_dump($r->rawCommand('BLPOP', 'php-rs-commands:missing', 0.01));
}
$r->del('hash', 'string', 'set', 'list', 'zset', 'zother', 'zunion');
