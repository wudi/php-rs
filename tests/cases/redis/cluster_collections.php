<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$r = new RedisCluster(null, ['127.0.0.1:' . $port]);
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
$hash = '{collections}:hash';
$list = '{collections}:list';
$set = '{collections}:set';
$dest = '{collections}:dest';
$sorted = '{collections}:sorted';
$r->del($hash, $list, $set, $dest, $sorted);

var_dump($r->hset($hash, 'a', ['bytes' => "a\0b"]));
var_dump($r->hset($hash, ['bulkA' => 'a', 'bulkB' => 'b']));
var_dump($r->hmset($hash, ['b' => 2, 'c' => null]));
var_dump($r->hsetnx($hash, 'b', 'ignored'), $r->hexists($hash, 'c'));
var_dump($r->hmget($hash, ['missing', 'b', 'a', 'c']), $r->hdel($hash, 'a', 'c'));
var_dump($r->lpush($list, 'a', ['b'], 'a'), $r->lrem($list, 'a', -1), $r->lget($list, 1));
var_dump($r->sadd($set, 'x'), $r->srandmember($set), $r->spop($set, 0));
var_dump($r->smove($set, $dest, 'x'), $r->smismember($dest, 'x', 'missing'), $r->spop($dest, 1));
var_dump($r->zadd($sorted, 1, 'x', 3, 'y'), $r->zmscore($sorted, 'y', 'missing', 'x'));
var_dump($r->zrangebyscore($sorted, '0', '4', ['withscores' => true]));
var_dump($r->zremrangebyscore($sorted, '2', '4'), $r->zrem($sorted, 'x'));
var_dump($r->touch($hash, $list), @$r->touch($hash, '{other}:list'), @$r->smove($set, '{other}:dest', 'x'));
var_dump($r->del($hash, $list, $set, $dest, $sorted));

$first = '{collections}:first';
$second = '{other}:second';
$third = '{collections}:third';
$r->del($first, $second, $third);
$r->set($first, 'existing');
var_dump($r->msetnx([$first => 1, $second => 2, $third => 3]));
var_dump($r->mget([$first, $second, $third]), @$r->exists($first, $second));
var_dump($r->multi()->msetnx([$first => 4, $third => 5])->exec());
var_dump($r->del($first, $second, $third));

var_dump($r->eval('return {KEYS[1], ARGV[1]}', [$first, "arg\0value"], 1));
var_dump($r->eval_ro('return 42'), @$r->eval('return 0', [$first, $second], 2));
var_dump($r->eval('return nil'), $r->multi()->eval('return nil')->exec());
var_dump($r->setbit($first, 3, true), $r->getbit($first, 3));
var_dump($r->setbit($first, 3, false), $r->bitcount($first));
var_dump($r->del($first));
$r->clearTransferredBytes();
$r->zadd($sorted, 1, false, 3, null);
var_dump($r->zincrby($sorted, 2, false), $r->zrem($sorted, null));
[$sent, $received] = $r->getTransferredBytes();
var_dump($sent > 0, $received > 0);
$r->clearTransferredBytes();
var_dump($r->getTransferredBytes());
$r->del($sorted);
$lex = '{collections}:lex';
$r->del($lex);
$r->zadd($lex, 1, 'a', 1, 'b');
var_dump($r->zrevrangebylex($lex, '+', '-'), $r->zrevrangebylex($lex, '+', '-', 0, 1));
$r->del($lex);

$r->zadd($first, 1, 'a', 2, 'shared');
$r->zadd($third, 3, 'shared', 4, 'b');
var_dump($r->zdiff([$first, $third]), $r->zinter([$first, $third]), $r->zunion([$first, $third]));
var_dump($r->zinterstore($sorted, [$first, $third]), $r->zpopmin($sorted));
var_dump($r->del($first, $third));
