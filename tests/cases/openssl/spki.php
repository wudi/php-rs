<?php
// requires: openssl
// openssl_spki_new/verify/export/export_challenge (generated key: only shape is asserted)
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$det = openssl_pkey_get_details($key);

$spki = openssl_spki_new($key, 'challenge string', OPENSSL_ALGO_SHA256);
var_dump(is_string($spki), substr($spki, 0, 6));
// the SPKAC= prefix is not part of the base64 body
var_dump(openssl_spki_verify($spki));
$b64 = preg_replace('/SPKAC=/', '', $spki);
var_dump(openssl_spki_verify($b64));
var_dump(openssl_spki_export_challenge($b64));
var_dump(preg_replace('/\s+/', '', openssl_spki_export($b64)) === preg_replace('/\s+/', '', $det['key']));
// CRLF and stray newlines are stripped before decoding
var_dump(openssl_spki_verify(str_replace("\n", "\r\n", $b64)));
// no challenge
$n = preg_replace('/SPKAC=/', '', openssl_spki_new($key, '', OPENSSL_ALGO_SHA1));
var_dump(openssl_spki_verify($n));
var_dump(@openssl_spki_export_challenge($n));
// corrupt input
var_dump(@openssl_spki_verify('notbase64!!'));
var_dump(@openssl_spki_verify(''));
var_dump(@openssl_spki_export('AAAA'));
var_dump(@openssl_spki_export_challenge('AAAA'));
// unknown digest
var_dump(@openssl_spki_new($key, 'x', 9999));
// a public key cannot sign
var_dump(@openssl_spki_new(openssl_pkey_get_public($det['key']), 'x', OPENSSL_ALGO_SHA256));
while (openssl_error_string() !== false);
