<?php
// requires: openssl
// the three handle types are opaque: not serializable, not cloneable, not arrays
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$csr = openssl_csr_new(['commonName' => 'objects.example'], $key);
$cert = openssl_csr_sign($csr, null, $key, 1);

foreach (['key' => $key, 'csr' => $csr, 'cert' => $cert] as $k => $o) {
    var_dump(get_class($o), $o instanceof OpenSSLAsymmetricKey, $o instanceof OpenSSLCertificateSigningRequest, $o instanceof OpenSSLCertificate);
    var_dump((array) $o);
}
function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
t(fn() => serialize($key));
t(fn() => serialize($cert));
t(fn() => clone $key);
t(fn() => clone $cert);
t(fn() => new OpenSSLAsymmetricKey());
t(fn() => new OpenSSLCertificate());
t(fn() => new OpenSSLCertificateSigningRequest());
// misuse: the wrong handle kind or garbage input
t(fn() => openssl_x509_parse($key));
t(fn() => openssl_csr_get_subject($key));
t(fn() => openssl_pkey_get_details($cert));
t(fn() => openssl_x509_fingerprint($csr));
t(fn() => openssl_sign('data', $sig, $cert));
t(fn() => openssl_pkey_get_public(12345));
// csr_from_param is silent: a bad value yields false with no warning
t(fn() => openssl_csr_get_subject(false));
t(fn() => openssl_csr_get_public_key(false));
while (openssl_error_string() !== false);
