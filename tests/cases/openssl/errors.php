<?php
// requires: openssl
// openssl_error_string() queue semantics + extension introspection
var_dump(openssl_error_string());
var_dump(@openssl_pkey_get_private('garbage'));
$e1 = openssl_error_string();
var_dump(is_string($e1), strpos($e1, 'error:') === 0);
var_dump(openssl_error_string());
var_dump(openssl_error_string());
// several errors queue up, oldest first
@openssl_pkey_get_private('a');
@openssl_pkey_get_private('b');
$n = 0;
while (openssl_error_string() !== false) $n++;
var_dump($n > 0);
// a successful call does not clear errors
@openssl_pkey_get_private('c');
openssl_digest('x', 'sha256');
var_dump(openssl_error_string() !== false);
while (openssl_error_string() !== false);
var_dump(openssl_error_string());
// introspection
var_dump(extension_loaded('openssl'));
var_dump(phpversion('openssl') !== false);
$f = get_extension_funcs('openssl');
var_dump(is_array($f), in_array('openssl_encrypt', $f, true), in_array('openssl_spki_new', $f, true));
var_dump(in_array('openssl', get_loaded_extensions(), true));
var_dump(defined('OPENSSL_RAW_DATA'), OPENSSL_RAW_DATA, OPENSSL_ZERO_PADDING, OPENSSL_DONT_ZERO_PAD_KEY);
var_dump(OPENSSL_KEYTYPE_RSA, OPENSSL_KEYTYPE_DSA, OPENSSL_KEYTYPE_DH, OPENSSL_KEYTYPE_EC);
var_dump(OPENSSL_VERSION_TEXT !== '');
var_dump(X509_PURPOSE_SSL_CLIENT, X509_PURPOSE_SSL_SERVER, X509_PURPOSE_ANY);
var_dump(OPENSSL_PKCS1_PADDING, OPENSSL_PKCS1_OAEP_PADDING, OPENSSL_NO_PADDING);
var_dump(OPENSSL_ALGO_SHA1, OPENSSL_ALGO_MD5, OPENSSL_ALGO_SHA256);
