<?php
// requires: redis session
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

ini_set('session.save_handler', 'rediscluster');
ini_set('session.save_path', 'seed[]=127.0.0.1:' . $port . '&prefix=php-rs-cluster-session%3A');
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
ini_set('session.gc_maxlifetime', '60');

session_id('php-rs-redis-cluster-test');
$started = session_start();
$_SESSION['value'] = [1, 2, 3];
$closed = session_write_close();
$opened = session_start();
$value = $_SESSION['value'];
$destroyed = session_destroy();

var_dump($started, $closed, $opened, $value, $destroyed);
