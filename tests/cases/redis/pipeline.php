<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis(['port' => (int) $port]);
$key = 'php-rs:transaction';
$r->del($key);
var_dump($r->pipeline()->ping()->multi()->set($key, 'v')->get($key)->exec()->ping()->exec());
var_dump($r->pipeline()->lPush($key, 'wrong type')->get($key)->exec());
var_dump($r->getLastError(), $r->clearLastError(), $r->getLastError());
$r->watch($key);
$other = new Redis(['port' => (int) $port]);
$other->set($key, 'changed');
var_dump($r->multi()->get($key)->exec(), $r->getMode());
$r->del($key);
