<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$seeds = ['127.0.0.1:' . $port];
$r = new RedisCluster(null, $seeds, 1, 1);
$other = new RedisCluster(null, $seeds, 1, 1);
$a = 'php-rs:{one}:tx';
$b = 'php-rs:{two}:tx';
$c = 'php-rs:{three}:tx';
$missing = 'php-rs:{one}:missing';
$r->del($a, $b, $c, $missing);

var_dump($r->multi() === $r);
var_dump($r->set($a, 'one') === $r, $r->set($b, 'two') === $r, $r->set($c, 'three') === $r);
var_dump($r->get($a)->mget([$b, $a, $c, $missing, $b])->ping($a)->get($b)->exec());

var_dump($r->watch($a));
$other->set($a, 'changed');
var_dump($r->multi()->get($a)->get($b)->get($c)->exec());
var_dump($r->watch($b), $r->unwatch());
$other->set($b, 'not watched');
var_dump($r->multi()->get($b)->exec());

var_dump($r->multi()->set($a, 'discarded')->discard(), $r->get($a));
var_dump($r->multi()->exec());

var_dump($r->multi()->rPush($a, 'wrong type')->get($a)->get($c)->exec());
$samePrimary = 'php-rs:{four}:tx';
$r->del($samePrimary);
try {
    $r->multi()->set($a, 'also discarded')->set($samePrimary, 'cross-slot')->exec();
} catch (RedisClusterException $error) {
    var_dump($error->getMessage());
}
var_dump($other->get($a), $other->get($samePrimary));
$other->del($a, $b, $c, $samePrimary);
