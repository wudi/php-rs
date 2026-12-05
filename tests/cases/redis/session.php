<?php
// requires: redis session
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

ini_set('session.save_handler', 'redis');
ini_set('session.save_path', 'tcp://127.0.0.1:' . $port . '?prefix=php-rs-session%3A&database=2');
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
ini_set('redis.session.locking_enabled', '1');
ini_set('redis.session.lock_expire', '15');
ini_set('session.gc_maxlifetime', '300');

$r = new Redis(['port' => (int) $port, 'database' => 2]);
$id = 'php-rs-redis-test';
$key = 'php-rs-session:' . $id;
$r->del($key, $key . '_LOCK');

session_id($id);
$started = session_start();
$locked = $r->exists($key . '_LOCK');
$_SESSION['value'] = "a\0b";
$wrote = session_write_close();
$raw = $r->get($key);
$unlocked = !$r->exists($key . '_LOCK');
$ttl = $r->ttl($key);
$reopened = session_start();
$value = $_SESSION['value'];
$destroyed = session_destroy();

var_dump($started, $locked, $wrote, $raw, $unlocked, $ttl > 0 && $ttl <= 300);
var_dump($reopened, $value, $destroyed, $r->exists($key), $r->exists($key . '_LOCK'));
