<?php
// requires: openssl
// openssl_pkey_derive with x25519 (generated keys: only shape is asserted)
$a = openssl_pkey_new(['x25519' => []]);
$b = openssl_pkey_new(['x25519' => []]);
var_dump(get_class($a), get_class($b));
$da = openssl_pkey_get_details($a);
var_dump(array_keys($da), $da['bits'], $da['type']);
$d1 = openssl_pkey_derive(openssl_pkey_get_details($b)['key'], $a);
$d2 = openssl_pkey_derive(openssl_pkey_get_details($a)['key'], $b);
var_dump(strlen($d1), $d1 === $d2);
// deriving with yourself is not symmetric but still works
var_dump(strlen(openssl_pkey_derive(openssl_pkey_get_details($a)['key'], $a)));

function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
// RSA keys cannot derive
$rsa = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
t(fn() => @openssl_pkey_derive(openssl_pkey_get_details($rsa)['key'], $rsa));
t(fn() => @openssl_pkey_derive('garbage', $a));
t(fn() => @openssl_pkey_derive(openssl_pkey_get_details($a)['key'], $rsa));
while (openssl_error_string() !== false);
// x448 if the provider offers it
$x = @openssl_pkey_new(['x448' => []]);
var_dump($x instanceof OpenSSLAsymmetricKey);
if ($x) {
    var_dump(strlen(openssl_pkey_derive(openssl_pkey_get_details($x)['key'], $x)));
}
// EC curves still generate and export
$ec = openssl_pkey_new(['curve_name' => 'secp384r1', 'private_key_type' => OPENSSL_KEYTYPE_EC]);
var_dump(openssl_pkey_get_details($ec)['ec']['curve_name']);
var_dump(openssl_pkey_get_details($ec)['bits']);
