<?php
// requires: openssl
// openssl_public_encrypt / openssl_private_encrypt and the reverse operations
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$det = openssl_pkey_get_details($key);
$pub = $det['key'];
$data = 'the quick brown fox';

$enc = '';
var_dump(openssl_public_encrypt($data, $enc, $pub), strlen($enc));
var_dump(openssl_private_decrypt($enc, $dec, $key), $dec);
$enc = '';
var_dump(openssl_public_encrypt($data, $enc, $key), strlen($enc));
var_dump(openssl_private_decrypt($enc, $dec, $key), $dec);
// OAEP with a digest
$enc = '';
var_dump(openssl_public_encrypt($data, $enc, $pub, OPENSSL_PKCS1_OAEP_PADDING, 'sha256'), strlen($enc));
var_dump(openssl_private_decrypt($enc, $dec, $key, OPENSSL_PKCS1_OAEP_PADDING, 'sha256'), $dec);
// the OAEP digest must match
var_dump(@openssl_private_decrypt($enc, $dec, $key, OPENSSL_PKCS1_OAEP_PADDING, 'sha1'));
// private encrypt / public decrypt
$sig = '';
var_dump(openssl_private_encrypt($data, $sig, $key), strlen($sig));
var_dump(openssl_public_decrypt($sig, $dec, $pub), $dec);
var_dump(@openssl_public_decrypt($sig, $dec, $key));
var_dump(@openssl_private_decrypt($sig, $dec, $pub));
while (openssl_error_string() !== false);
// a private key where a public one is wanted is refused
function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
t(fn() => openssl_public_encrypt($data, $out, $key));
t(fn() => openssl_public_decrypt($sig, $out, $key));
while (openssl_error_string() !== false);
// data too long for the key
var_dump(@openssl_public_encrypt(str_repeat('x', 200), $out, $pub));
// garbage ciphertext
var_dump(@openssl_private_decrypt(str_repeat("\0", 128), $out, $key));
while (openssl_error_string() !== false);
