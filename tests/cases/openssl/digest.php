<?php
// requires: openssl
// openssl_digest / openssl_pbkdf2 / random bytes; method lists
var_dump(openssl_digest('abc', 'sha256'));
var_dump(bin2hex(openssl_digest('abc', 'sha1', true)));
var_dump(openssl_digest('abc', 'md5'));
var_dump(in_array('sha256', openssl_get_md_methods(), true));
var_dump(in_array('SHA256', openssl_get_md_methods(true), true));
var_dump(@openssl_digest('abc', 'nope'));
var_dump(openssl_pbkdf2('password', 'salt', 16, 1000, 'sha256'));
var_dump(bin2hex(openssl_pbkdf2('password', 'salt', 32, 1000, 'sha1')));
var_dump(strlen(openssl_pbkdf2('p', '', 64, 1, 'sha512')));
var_dump(@openssl_pbkdf2('p', 's', 8, 1, 'nope'));
var_dump(strlen(openssl_random_pseudo_bytes(16)));
var_dump(strlen(openssl_random_pseudo_bytes(0)));
$s = '';
var_dump(openssl_random_pseudo_bytes(8, $s), is_string($s));
var_dump(openssl_digest('', 'sha256'));
var_dump(openssl_digest('abc', 'sha256', null));
function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
t(fn() => openssl_pbkdf2('p', 's', 0, 1, 'sha256'));
t(fn() => openssl_pbkdf2('p', 's', 8, 0, 'sha256'));
t(fn() => openssl_random_pseudo_bytes(-1));
while (openssl_error_string() !== false);
