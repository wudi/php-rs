<?php
// requires: openssl
// key generation, export, inspection, sign/verify (no random key material printed)
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
var_dump(get_class($key), $key instanceof OpenSSLAsymmetricKey);

$pem = '';
var_dump(openssl_pkey_export($key, $pem));
$lines = explode("\n", $pem);
var_dump($lines[0], $lines[count($lines) - 2]);

$enc = '';
var_dump(openssl_pkey_export($key, $enc, 'secret'));
$elines = explode("\n", $enc);
var_dump($elines[0], $elines[count($elines) - 2]);
var_dump(openssl_pkey_get_private($enc, 'secret') instanceof OpenSSLAsymmetricKey);
var_dump(@openssl_pkey_get_private($enc));
while (openssl_error_string() !== false);
var_dump(openssl_pkey_get_private($enc, '') === false);
while (openssl_error_string() !== false);

$d = openssl_pkey_get_details($key);
var_dump($d['bits'], $d['type'], array_keys($d));
var_dump(explode("\n", $d['key'])[0]);
$pub = openssl_pkey_get_public($d['key']);
var_dump($pub instanceof OpenSSLAsymmetricKey);
var_dump(openssl_pkey_get_public($pem) instanceof OpenSSLAsymmetricKey);
var_dump(openssl_pkey_get_details($pub)['bits']);

// sign / verify
$data = 'data to sign';
foreach ([OPENSSL_ALGO_SHA1, OPENSSL_ALGO_SHA256, OPENSSL_ALGO_SHA512] as $algo) {
    $sig = '';
    var_dump(openssl_sign($data, $sig, $key, $algo), strlen($sig));
    var_dump(openssl_verify($data, $sig, $pub, $algo));
    var_dump(openssl_verify($data . 'x', $sig, $pub, $algo));
    var_dump(openssl_verify($data, $sig, $pub, 'sha' . ($algo === OPENSSL_ALGO_SHA1 ? '1' : ($algo === OPENSSL_ALGO_SHA256 ? '256' : '512'))));
}
$sig = '';
var_dump(@openssl_sign($data, $sig, $key, 'nope'));
var_dump(openssl_verify($data, 'bogus', $pub, OPENSSL_ALGO_SHA256));
while (openssl_error_string() !== false);

// EC key: only metadata is deterministic
$ec = openssl_pkey_new(['curve_name' => 'prime256v1', 'private_key_type' => OPENSSL_KEYTYPE_EC]);
$ed = openssl_pkey_get_details($ec);
var_dump($ed['type'], array_keys($ed['ec']), $ed['ec']['curve_name'], $ed['ec']['curve_oid'], $ed['bits']);
// Random EC components can have leading zero bytes (31 rather than 32
// encoded bytes). A fixed test key keeps the length comparison deterministic
// and still exercises the minimal-width private scalar encoding.
$fixed = openssl_pkey_get_private(file_get_contents(__DIR__ . '/fixtures/ec-leading-zero.pem'));
$fixed_details = openssl_pkey_get_details($fixed);
var_dump(strlen($fixed_details['ec']['x']), strlen($fixed_details['ec']['y']), strlen($fixed_details['ec']['d']));

// curve that does not exist
var_dump(@openssl_pkey_new(['curve_name' => 'nope', 'private_key_type' => OPENSSL_KEYTYPE_EC]));
while (openssl_error_string() !== false);

// free
var_dump(openssl_pkey_free($pub));
var_dump($key instanceof OpenSSLAsymmetricKey);
