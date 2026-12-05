<?php
// requires: redis
$hosts = getenv('PHP_RS_REDIS_ARRAY_HOSTS');
if ($hosts === false) {
    exit;
}

$hosts = explode(',', $hosts);
$r = new RedisArray($hosts);
var_dump($r->_hosts(), $r->ping());
var_dump($r->_target('php-rs:{shared}:1') === $r->_target('php-rs:{shared}:2'));
var_dump($r->_instance($hosts[0]) instanceof Redis);
var_dump($r->mset(['php-rs:one' => 'one', 'php-rs:two' => "t\0wo"]));
var_dump($r->mget(['php-rs:two', 'php-rs:missing', 'php-rs:one']));
var_dump($r->get('php-rs:one'), $r->set('php-rs:one', 'new'));
var_dump($r->del(['php-rs:one', 'php-rs:two']));

$first = 'php-rs:{shard-array}:first';
$second = 'php-rs:{shard-array}:second';
$host = $r->_target($first);
var_dump($r->multi($host)->mset([$first => 'first', $second => 'second'])->exec());
var_dump($r->multi($host)->mget([$second, $first])->del($first, $second)->exec());
var_dump($r->multi($host)->set($first, 'discarded')->discard(), $r->get($first));
var_dump($r->multi($host)->unwatch(), $r->discard());
var_dump($r->exec(), $r->discard());
var_dump($r->mget([]), $r->mset([]), $r->del([]));

ini_set('redis.arrays.names', 'php_rs');
ini_set('redis.arrays.hosts', http_build_query(['php_rs' => $hosts]));
ini_set('redis.arrays.readtimeout', 'php_rs=0.5');
ini_set('redis.arrays.retryinterval', 'php_rs=3');
$named = new RedisArray('php_rs');
$node = $named->_instance($hosts[0]);
var_dump($named->_hosts(), $node->getReadTimeout(), $node->getOption(Redis::OPT_BACKOFF_BASE));
