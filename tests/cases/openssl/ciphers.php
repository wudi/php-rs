<?php
// requires: openssl
// openssl_encrypt/decrypt: base64 default, OPENSSL_RAW_DATA, padding options, failures
$key = '0123456789abcdef';
$iv = '1234567890123456';
$data = 'the quick brown fox jumps over';

var_dump(openssl_encrypt($data, 'aes-128-cbc', $key, 0, $iv));
var_dump(openssl_encrypt($data, 'aes-128-cbc', $key, OPENSSL_RAW_DATA, $iv) === base64_decode(openssl_encrypt($data, 'aes-128-cbc', $key, 0, $iv)));
$raw = openssl_encrypt($data, 'aes-128-cbc', $key, OPENSSL_RAW_DATA, $iv);
var_dump(strlen($raw), bin2hex($raw));
var_dump(openssl_decrypt($raw, 'aes-128-cbc', $key, OPENSSL_RAW_DATA, $iv));
var_dump(openssl_encrypt($data, 'aes-256-ecb', str_repeat('k', 32), 0));
var_dump(openssl_decrypt(openssl_encrypt($data, 'aes-256-ecb', str_repeat('k', 32), 0), 'aes-256-ecb', str_repeat('k', 32), 0));

// zero padding: no padding block is added
$two = 'exactly sixteen!';
$padded = openssl_encrypt($two, 'aes-128-cbc', $key, OPENSSL_RAW_DATA | OPENSSL_ZERO_PADDING, $iv);
var_dump(strlen($padded), openssl_decrypt($padded, 'aes-128-cbc', $key, OPENSSL_RAW_DATA | OPENSSL_ZERO_PADDING, $iv));

// AEAD
$tag = '';
$ct = openssl_encrypt($data, 'aes-128-gcm', $key, OPENSSL_RAW_DATA, '0123456789ab', $tag);
var_dump(strlen($ct), strlen($tag));
var_dump(openssl_decrypt($ct, 'aes-128-gcm', $key, OPENSSL_RAW_DATA, '0123456789ab', $tag));
// chacha20-poly1305 is AEAD too: no IV length check, and the tag is mandatory
$tag = null;
var_dump(bin2hex(openssl_encrypt('data', 'chacha20-poly1305', 'password', OPENSSL_RAW_DATA, str_repeat('x', 12), $tag, '', 16)), strlen($tag));
var_dump(openssl_decrypt(openssl_encrypt('data', 'chacha20-poly1305', 'password', OPENSSL_RAW_DATA, str_repeat('x', 12), $tag2, '', 16), 'chacha20-poly1305', 'password', OPENSSL_RAW_DATA, str_repeat('x', 12), $tag2));
t(fn() => @openssl_encrypt('data', 'chacha20-poly1305', 'password', 0, str_repeat('x', 32)));

var_dump(openssl_cipher_iv_length('aes-128-cbc'), openssl_cipher_iv_length('aes-256-ecb'));
var_dump(openssl_cipher_key_length('aes-256-cbc'));
var_dump(in_array('aes-128-cbc', openssl_get_cipher_methods(), true));

function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
// unknown cipher
t(fn() => @openssl_encrypt($data, 'nope', $key, 0, $iv));
// short IV
t(fn() => @openssl_encrypt($data, 'aes-128-cbc', $key, 0, 'short'));
// bad key size
t(fn() => @openssl_encrypt($data, 'aes-128-cbc', 'k', 0, $iv));
// empty key
t(fn() => @openssl_encrypt($data, 'aes-128-cbc', '', 0, $iv));
// decrypt garbage
t(fn() => @openssl_decrypt($raw, 'aes-128-cbc', str_repeat('z', 16), OPENSSL_RAW_DATA, $iv));
// decrypt non-ciphertext
t(fn() => @openssl_decrypt('not base64!!', 'aes-128-cbc', $key, 0, $iv));
while (openssl_error_string() !== false);
