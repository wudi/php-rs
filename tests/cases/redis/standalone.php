<?php
// requires: redis
// Run against an isolated Redis fixture by setting PHP_RS_REDIS_PORT.
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis();
var_dump(phpversion('redis'), (new ReflectionClass(RedisException::class))->getParentClass()->getName());
var_dump($r->isConnected(), $r->connect('127.0.0.1', (int) $port));
$prefix = 'php-rs-redis:';
$r->setOption(Redis::OPT_PREFIX, $prefix);
$r->del('string', 'counter', 'hash', 'list', 'set', 'zset', 'missing');
var_dump($r->set('string', "a\0b\xff"), bin2hex($r->get('string')));
var_dump($r->mget(['string', 'missing']), $r->set('string', 'new', ['NX']));
var_dump($r->set('string', 'new', ['GET']), $r->get('string'));
var_dump($r->incr('counter'), $r->incr('counter', 3), $r->decr('counter'));
var_dump($r->hSet('hash', 'f', 'v'), $r->hGetAll('hash'));
var_dump($r->rPush('list', 'first', 'second'), $r->lRange('list', 0, -1), $r->lPop('list'));
var_dump($r->sAdd('set', 'member'), $r->sMembers('set'));
var_dump($r->zAdd('zset', 1.5, 'member'), $r->zRange('zset', 0, -1, true));

var_dump($r->pipeline()->set('counter', 2)->incr('counter')->get('missing')->exec());
var_dump($r->multi()->set('counter', 4)->incr('counter')->get('counter')->exec());
var_dump($r->multi()->set('counter', 99)->discard(), $r->get('counter'));

$cursor = null;
var_dump($r->hScan('hash', $cursor), $cursor, $r->hScan('hash', $cursor));
var_dump($r->getLastError(), $r->get('hash'), $r->getLastError(), $r->clearLastError());

$r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
var_dump($r->set('string', ['foo' => [1, null, false]]), $r->get('string'));
$r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_JSON);
var_dump($r->set('string', [1, null, false]), $r->get('string'));
$packed = $r->_pack(['<tag>' => 1729]);
var_dump($packed, $r->_unpack($packed));
$r->del('zset');
$r->zAdd('zset', 1.5, 'member');
var_dump($r->zRange('zset', 0, -1, true));

$r->del('string', 'counter', 'hash', 'list', 'set', 'zset');
var_dump($r->close(), $r->isConnected());
