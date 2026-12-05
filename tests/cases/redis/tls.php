<?php
// requires: redis openssl
$port = getenv('PHP_RS_REDIS_TLS_PORT');
$ca = getenv('PHP_RS_REDIS_TLS_CA');
if ($port === false || $ca === false) {
    exit;
}

$r = new Redis();
$context = ['stream' => ['cafile' => $ca, 'verify_peer' => true, 'verify_peer_name' => true]];
var_dump($r->connect('tls://127.0.0.1', (int) $port, 1, null, 0, 1, $context));
var_dump($r->ping(), $r->set('php-rs:tls', 'secure'), $r->get('php-rs:tls'));
$r->del('php-rs:tls');
var_dump($r->close());
