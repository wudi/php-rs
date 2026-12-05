<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$r = new RedisCluster(null, ['127.0.0.1:' . $port]);
$masters = $r->_masters();
var_dump(count($masters), $r->_redir());
var_dump($r->ping($masters[0]), $r->echo($masters[0], "hello\0redis"));
var_dump($r->role($masters[0])[0], $r->cluster($masters[0], 'KEYSLOT', 'php-rs:{one}'));
var_dump($r->mset(['php-rs:{one}' => 'one', 'php-rs:{two}' => "t\0wo"]));
var_dump($r->mget(['php-rs:{two}', 'php-rs:{missing}', 'php-rs:{one}']));
var_dump($r->set('php-rs:{one}', 'new'), $r->get('php-rs:{one}'));
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$sha = $r->script('{one}', 'LOAD', 'return ARGV[1]');
var_dump($sha, $r->script('{one}', 'EXISTS', $sha), $r->evalsha($sha, ['{one}', "arg\0value"], 1));
var_dump($r->del('{one}', '{two}'), $r->close());
