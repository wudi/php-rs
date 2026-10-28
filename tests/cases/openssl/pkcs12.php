<?php
// requires: openssl
// openssl_pkcs12_export / _read roundtrip (generated key: only the shape is asserted)
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$csr = openssl_csr_new(['commonName' => 'pkcs12.example'], $key, ['digest_alg' => 'sha256']);
$cert = openssl_csr_sign($csr, null, $key, 30, ['digest_alg' => 'sha256'], 1);

$p12 = '';
var_dump(openssl_pkcs12_export($cert, $p12, $key, 'pass'));
var_dump(strlen($p12) > 100);

$out = [];
var_dump(openssl_pkcs12_read($p12, $out, 'pass'));
var_dump(array_keys($out));
$lines = explode("\n", $out['cert']);
var_dump($lines[0], $lines[count($lines) - 2]);
var_dump(explode("\n", $out['pkey'])[0]);
var_dump(isset($out['extracerts']), isset($out['friendly_name']) ? $out['friendly_name'] : null);

$bad = [];
var_dump(@openssl_pkcs12_read($p12, $bad, 'wrong'), $bad);
while (openssl_error_string() !== false);
var_dump(@openssl_pkcs12_read('garbage', $bad, 'pass'));
while (openssl_error_string() !== false);

// friendly name and extra certs
$p12b = '';
$opts = ['friendly_name' => 'my cert'];
var_dump(openssl_pkcs12_export($cert, $p12b, $key, 'pass', $opts));
$out2 = [];
var_dump(openssl_pkcs12_read($p12b, $out2, 'pass'));
var_dump($out2['friendly_name']);

$p12c = '';
$opts2 = ['extracerts' => [$cert]];
var_dump(openssl_pkcs12_export($cert, $p12c, $key, 'pass', $opts2));
$out3 = [];
var_dump(openssl_pkcs12_read($p12c, $out3, 'pass'));
var_dump(is_array($out3['extracerts']), count($out3['extracerts']));
// two extra certs come back in reverse stack order (the C pops)
$cert2 = openssl_csr_sign($csr, null, $key, 30, ['digest_alg' => 'sha256'], 2);
$p12e = '';
var_dump(openssl_pkcs12_export($cert, $p12e, $key, 'pass', ['extracerts' => [$cert, $cert2]]));
$out5 = [];
var_dump(openssl_pkcs12_read($p12e, $out5, 'pass'));
foreach ($out5['extracerts'] as $pem) {
    echo openssl_x509_parse($pem)['serialNumber'], "\n";
}

// export to file and read it back with the file:// scheme
$tmp = sys_get_temp_dir() . '/php-rs-p12-' . getmypid() . '.p12';
var_dump(openssl_pkcs12_export_to_file($cert, $tmp, $key, 'pass'));
var_dump(filesize($tmp) > 100);
$out4 = [];
var_dump(openssl_pkcs12_read('file://' . $tmp, $out4, 'pass'), array_keys($out4));
unlink($tmp);

// mismatched key / cert
$other = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$p12d = '';
var_dump(@openssl_pkcs12_export($cert, $p12d, $other, 'pass'));
while (openssl_error_string() !== false);

// bad key argument and an unwritable output path
var_dump(openssl_pkcs12_export($cert, $p12d, null, 'pass'));
while (openssl_error_string() !== false);
var_dump(openssl_pkcs12_export_to_file($cert, __DIR__, $key, 'pass'));
while (openssl_error_string() !== false);
