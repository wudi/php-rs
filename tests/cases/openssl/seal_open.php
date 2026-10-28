<?php
// requires: openssl
// openssl_seal / openssl_open: hybrid encryption to one and two recipients
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$pub = openssl_pkey_get_details($key)['key'];
$data = str_repeat('the quick brown fox ', 20);

$sealed = '';
$ekeys = [];
$iv = '';
$len = openssl_seal($data, $sealed, $ekeys, [$pub], 'aes-128-cbc', $iv);
var_dump($len === strlen($sealed), is_string($sealed), count($ekeys), strlen($iv));
$opened = '';
var_dump(openssl_open($sealed, $opened, $ekeys[0], $key, 'aes-128-cbc', $iv));
var_dump($opened === $data);

// an explicitly passed null iv is allowed for seal (it is filled in)
$s6 = '';
$e6 = [];
$iv6 = null;
var_dump(openssl_seal($data, $s6, $e6, [$pub], 'aes-128-cbc', $iv6) === strlen($s6), strlen($iv6));

// two recipients: either private key opens it
$k2 = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$pub2 = openssl_pkey_get_details($k2)['key'];
$sealed2 = '';
$ekeys2 = [];
$iv2 = '';
var_dump(openssl_seal($data, $sealed2, $ekeys2, [$pub, $pub2], 'aes-256-cbc', $iv2) === strlen($sealed2));
var_dump(count($ekeys2));
$o = '';
var_dump(openssl_open($sealed2, $o, $ekeys2[1], $k2, 'aes-256-cbc', $iv2), $o === $data);
$o = '';
var_dump(openssl_open($sealed2, $o, $ekeys2[0], $key, 'aes-256-cbc', $iv2), $o === $data);
$o = '';
var_dump(@openssl_open($sealed2, $o, $ekeys2[1], $key, 'aes-256-cbc', $iv2));
while (openssl_error_string() !== false);

function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
// bad iv length
var_dump(@openssl_open($sealed, $o, $ekeys[0], $key, 'aes-128-cbc', 'short'));
// unknown cipher
var_dump(@openssl_seal($data, $s7, $e7, [$pub], 'nope'));
var_dump(@openssl_open($sealed, $o, $ekeys[0], $key, 'nope', $iv));
while (openssl_error_string() !== false);
// omitted iv is a ValueError for seal and open
t(fn() => openssl_seal($data, $s8, $e8, [$pub], 'aes-128-cbc'));
t(fn() => openssl_open($sealed, $o, $ekeys[0], $key, 'aes-128-cbc'));
t(fn() => openssl_seal($data, $s9, $e9, [], 'aes-128-cbc', $iv));
t(fn() => openssl_seal($data, $s9, $e9, ['not a key'], 'aes-128-cbc', $iv));
while (openssl_error_string() !== false);
