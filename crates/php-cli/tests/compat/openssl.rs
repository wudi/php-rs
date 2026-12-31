#[cfg(feature = "ext-openssl")]
#[test]
fn csr_attribs() {
    super::Case::new(
        "openssl/csr_attribs.php",
        r#"<?php
// requires: openssl
// openssl_csr_new(): $extra_attributes names resolved through the config's oid_section
$pem = <<<'PEM'
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEArMpFePSNUHNHCiUWfsSPQxHaQTpDfogEISIMuGq5JhEuHWyl
HRe51JWZGi39a/PY9rAClfg/qqPnuxwFDoovhQsq9Kd0JnsXW11CMSqiBimf8vyg
GE/V2DIOiex7Ab8+5zEL7cCrNyXfDk+DuoT7Np3jaSE/u31OMUAzFz4/EL7Zqzlk
IMkHB/GSwLIJB8VbHt4Hunf28bLreTcjO/5QpNkSFtJ1PvbWRv3WheR5ykQQWGKF
9VgwYwS0Lu7YktLF2RGFZhIypUK8jazJiwsBRQ0faSCpAXTSPYh12GDegwAiKqGk
L+fayUdWGnnpYTVOysYL8mCoi9Ar0BPgtHEVvwIDAQABAoIBAGpg7XyWMxpAno/k
XYEWSo0kRJa75CnWW5R6fhJbwjlpglajONQ8czAqGeRARDFeI0lc+3qRJ8FKv7Q2
f/Z/pNnoEj4liiDWz350X/gdIztgDRVv6rCNFj7QMps/eEuPDo8PZySs5bxCGJ2a
3qLKlE7/za4/xhkMAEPaHppEvFb15dpomqP2Fjqei9afp8tD+xJv9BGtkFIy9acw
94AWQi974kgW7ZzfEf8RqHM0ExKiESCc26knbcBu0tQ892YHggMccUMk/UrVgR5d
vuGOBurlYGLBstSDSKCCe6la4N/FX3FiC3WhVNescnuTZPXcX3zebh7roGjgrTdd
6UJYBIECgYEA09XYihdwW66G9Y09OatzlzBh1Rvzjv2Vl5NmWHHb6vh38H4PcOof
S1pT0JvRzpt8uEs4i+Eda5PyQyp4iGtD+DQ07Dxh2jiixsE3PRFRG2wg2QCgDHnS
6vgV1VOqA/A4on4nhxLZXxhX4YvHaJYlm1bZ+amG+j5XiI/NtHJm9k8CgYEA0NB9
bAoaZnc06+T8rMaO45boX5SvYsCZbtY3VRl75SrbMal0IKfnXHELVHuei12LmlMs
LuFgG8jGO3+ncxUqMytoGvrmk/cM9tCNbDKVHtFbqz0qt9lkDAwLsBougKnVsNDW
Aae/tz/wYXJct86unfLh0xtvkx5Iz1we4cS1fZECgYA8YR+vfK7R8xUUuIVTAsOX
vHqmO6lYgH87DRCG9S0x9FB7g/LyxEjXOY/aTg+nTDpobUhY1nmESE8tRdXFTI27
GWZcT3m0sZ/z9u6/wUfVAST7tWnpJHAx+TR/8bDsHnSGHF836O98Y3vpFeZosSNW
+5J1zxRiD5LzocmIPXOLkQKBgEgHApxXx898YwbTj8zRGMysay89DFpV8RboUWHL
To83/y/cMbBp+kZKwAu+MGwGMndjJSRunUY4NRik6c+qh0nrORfFX+++Efy4529g
60scEDC7Apc0J2x4Yze1cED1VD6PaqJbiKffKD2UwyKr6lOVSgwVtKDcm2Tbc9OQ
lMHhAoGBAIPwYVxzWM6I6pr8x2TucpBZZReLytz7uzybMNvbKCrwlETbNNXubnfp
nPuPKzpeRI0y26pIIAbijzFW0MXq+kIu3H7we8TaImsJ1AaQCTYeoLWBVcr6RISk
3d4i7iT35aWCuhPVve0FNIv/u3jrqX2H2C2MXMiLOsw1GFxPvpi4
-----END RSA PRIVATE KEY-----
PEM;

$key = openssl_pkey_get_private($pem);
$cnf = __DIR__ . '/oid_section.cnf';
$dn = ['countryName' => 'GB', 'commonName' => 'attribs.example'];
$csr = openssl_csr_new($dn, $key, ['config' => $cnf, 'digest_alg' => 'sha256'], [
    'emailAddress' => 'info@example.com',
    'aansluitNummer' => '11112222',
    'postalCode' => 'N11',
]);
var_dump($csr instanceof OpenSSLCertificateSigningRequest);
var_dump(openssl_csr_get_subject($csr));
$out = '';
var_dump(openssl_csr_export($csr, $out), strlen($out));
// an unknown attribute name is a warning, not a failure
$bad = @openssl_csr_new($dn, $key, ['config' => $cnf], ['wrong' => 'x']);
var_dump($bad instanceof OpenSSLCertificateSigningRequest);
var_dump(openssl_csr_get_subject($bad));
while (openssl_error_string() !== false);
"#,
    )
    .with_script()
    .fixture(
        "openssl/oid_section.cnf",
        include_bytes!("../../../../tests/cases/openssl/oid_section.cnf"),
    )
    .check(
        r#"bool(true)
array(2) {
  ["C"]=>
  string(2) "GB"
  ["CN"]=>
  string(15) "attribs.example"
}
bool(true)
int(1054)
bool(true)
array(2) {
  ["C"]=>
  string(2) "GB"
  ["CN"]=>
  string(15) "attribs.example"
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn oid_file() {
    super::Case::new("openssl/oid_file.php", r#"<?php
// requires: openssl
// php_openssl_parse_config: an oid_file path expand_filepath cannot represent warns;
// a readable one loads object definitions silently.
$dir = sys_get_temp_dir() . '/php_rs_oidfile_case';
@mkdir($dir);
$long = $dir . '/' . str_repeat('a', 2000);
file_put_contents("$dir/bad.cnf", "oid_file = $long\n[ req ]\ndefault_bits = 1024\n");
$k = openssl_pkey_new(['config' => "$dir/bad.cnf", 'private_key_type' => OPENSSL_KEYTYPE_ED25519]);
var_dump($k instanceof OpenSSLAsymmetricKey);
file_put_contents("$dir/oids.txt", "phpRsTestOid : 1.3.6.1.4.1.99999.1\n");
file_put_contents("$dir/good.cnf", "oid_file = $dir/oids.txt\n[ req ]\ndefault_bits = 1024\n");
$k2 = openssl_pkey_new(['config' => "$dir/good.cnf", 'private_key_type' => OPENSSL_KEYTYPE_ED25519]);
var_dump($k2 instanceof OpenSSLAsymmetricKey);
echo "done\n";
@unlink("$dir/bad.cnf");
@unlink("$dir/good.cnf");
@unlink("$dir/oids.txt");
@rmdir($dir);
"#)
        .check(r#"
Warning: openssl_pkey_new(): Path for oid_file option must be a valid file path in Standard input code on line 9
bool(true)
bool(true)
done
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-openssl")]
#[test]
fn pkcs12() {
    super::Case::new("openssl/pkcs12.php", r#"<?php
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
"#)
        .with_script()
        .check(r#"bool(true)
bool(true)
bool(true)
array(2) {
  [0]=>
  string(4) "cert"
  [1]=>
  string(4) "pkey"
}
string(27) "-----BEGIN CERTIFICATE-----"
string(25) "-----END CERTIFICATE-----"
string(27) "-----BEGIN PRIVATE KEY-----"
bool(false)
NULL
bool(false)
array(0) {
}
bool(false)
bool(true)
bool(true)

Warning: Undefined array key "friendly_name" in @SCRIPT@ on line 32
NULL
bool(true)
bool(true)
bool(true)
int(1)
bool(true)
bool(true)
2
1
bool(true)
bool(true)
bool(false)
array(0) {
}
bool(false)

Warning: openssl_pkcs12_export(): Cannot get private key from parameter 3 in @SCRIPT@ on line 65
bool(false)

Warning: openssl_pkcs12_export_to_file(): Error opening file @ROOT@/tests/cases/openssl in @SCRIPT@ on line 67
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-openssl")]
#[test]
fn pkey() {
    super::Case::new("openssl/pkey.php", r#"<?php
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
"#)
        .with_script()
        .fixture("openssl/fixtures/ec-leading-zero.pem", include_bytes!("../../../../tests/cases/openssl/fixtures/ec-leading-zero.pem"))
        .check(r#"string(20) "OpenSSLAsymmetricKey"
bool(true)
bool(true)
string(27) "-----BEGIN PRIVATE KEY-----"
string(25) "-----END PRIVATE KEY-----"
bool(true)
string(37) "-----BEGIN ENCRYPTED PRIVATE KEY-----"
string(35) "-----END ENCRYPTED PRIVATE KEY-----"
bool(true)
bool(false)
bool(true)
int(1024)
int(0)
array(4) {
  [0]=>
  string(4) "bits"
  [1]=>
  string(3) "key"
  [2]=>
  string(3) "rsa"
  [3]=>
  string(4) "type"
}
string(26) "-----BEGIN PUBLIC KEY-----"
bool(true)
bool(false)
int(1024)
bool(true)
int(128)
int(1)
int(0)
int(1)
bool(true)
int(128)
int(1)
int(0)
int(1)
bool(true)
int(128)
int(1)
int(0)
int(1)
bool(false)
int(0)
int(3)
array(5) {
  [0]=>
  string(10) "curve_name"
  [1]=>
  string(9) "curve_oid"
  [2]=>
  string(1) "x"
  [3]=>
  string(1) "y"
  [4]=>
  string(1) "d"
}
string(10) "prime256v1"
string(19) "1.2.840.10045.3.1.7"
int(256)
int(32)
int(32)
int(31)
bool(false)

Deprecated: Function openssl_pkey_free() is deprecated since 8.0, as OpenSSLAsymmetricKey objects are freed automatically in @SCRIPT@ on line 60
NULL
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-openssl")]
#[test]
fn x509_read() {
    super::Case::new("openssl/x509_read.php", r#"<?php
// requires: openssl
// openssl_x509_read/export/verify/check_private_key with a fixed cert+key pair
$pem = <<<'PEM'
-----BEGIN RSA PRIVATE KEY-----
MIIEowIBAAKCAQEArMpFePSNUHNHCiUWfsSPQxHaQTpDfogEISIMuGq5JhEuHWyl
HRe51JWZGi39a/PY9rAClfg/qqPnuxwFDoovhQsq9Kd0JnsXW11CMSqiBimf8vyg
GE/V2DIOiex7Ab8+5zEL7cCrNyXfDk+DuoT7Np3jaSE/u31OMUAzFz4/EL7Zqzlk
IMkHB/GSwLIJB8VbHt4Hunf28bLreTcjO/5QpNkSFtJ1PvbWRv3WheR5ykQQWGKF
9VgwYwS0Lu7YktLF2RGFZhIypUK8jazJiwsBRQ0faSCpAXTSPYh12GDegwAiKqGk
L+fayUdWGnnpYTVOysYL8mCoi9Ar0BPgtHEVvwIDAQABAoIBAGpg7XyWMxpAno/k
XYEWSo0kRJa75CnWW5R6fhJbwjlpglajONQ8czAqGeRARDFeI0lc+3qRJ8FKv7Q2
f/Z/pNnoEj4liiDWz350X/gdIztgDRVv6rCNFj7QMps/eEuPDo8PZySs5bxCGJ2a
3qLKlE7/za4/xhkMAEPaHppEvFb15dpomqP2Fjqei9afp8tD+xJv9BGtkFIy9acw
94AWQi974kgW7ZzfEf8RqHM0ExKiESCc26knbcBu0tQ892YHggMccUMk/UrVgR5d
vuGOBurlYGLBstSDSKCCe6la4N/FX3FiC3WhVNescnuTZPXcX3zebh7roGjgrTdd
6UJYBIECgYEA09XYihdwW66G9Y09OatzlzBh1Rvzjv2Vl5NmWHHb6vh38H4PcOof
S1pT0JvRzpt8uEs4i+Eda5PyQyp4iGtD+DQ07Dxh2jiixsE3PRFRG2wg2QCgDHnS
6vgV1VOqA/A4on4nhxLZXxhX4YvHaJYlm1bZ+amG+j5XiI/NtHJm9k8CgYEA0NB9
bAoaZnc06+T8rMaO45boX5SvYsCZbtY3VRl75SrbMal0IKfnXHELVHuei12LmlMs
LuFgG8jGO3+ncxUqMytoGvrmk/cM9tCNbDKVHtFbqz0qt9lkDAwLsBougKnVsNDW
Aae/tz/wYXJct86unfLh0xtvkx5Iz1we4cS1fZECgYA8YR+vfK7R8xUUuIVTAsOX
vHqmO6lYgH87DRCG9S0x9FB7g/LyxEjXOY/aTg+nTDpobUhY1nmESE8tRdXFTI27
GWZcT3m0sZ/z9u6/wUfVAST7tWnpJHAx+TR/8bDsHnSGHF836O98Y3vpFeZosSNW
+5J1zxRiD5LzocmIPXOLkQKBgEgHApxXx898YwbTj8zRGMysay89DFpV8RboUWHL
To83/y/cMbBp+kZKwAu+MGwGMndjJSRunUY4NRik6c+qh0nrORfFX+++Efy4529g
60scEDC7Apc0J2x4Yze1cED1VD6PaqJbiKffKD2UwyKr6lOVSgwVtKDcm2Tbc9OQ
lMHhAoGBAIPwYVxzWM6I6pr8x2TucpBZZReLytz7uzybMNvbKCrwlETbNNXubnfp
nPuPKzpeRI0y26pIIAbijzFW0MXq+kIu3H7we8TaImsJ1AaQCTYeoLWBVcr6RISk
3d4i7iT35aWCuhPVve0FNIv/u3jrqX2H2C2MXMiLOsw1GFxPvpi4
-----END RSA PRIVATE KEY-----
PEM;

$cert = <<<'PEM'
-----BEGIN CERTIFICATE-----
MIIFIjCCAwqgAwIBAgICEAMwDQYJKoZIhvcNAQELBQAwVTELMAkGA1UEBhMCR0Ix
EDAOBgNVBAgMB0VuZ2xhbmQxEDAOBgNVBAoMB1BIUC5uZXQxEDAOBgNVBAsMB29w
ZW5zc2wxEDAOBgNVBAMMB3BocC5uZXQwHhcNMTgwMTE0MTgzNjMyWhcNMjYwNDAy
MTgzNjMyWjBGMQswCQYDVQQGEwJHQjEQMA4GA1UECAwHRW5nbGFuZDEQMA4GA1UE
CgwHUEhQLm5ldDETMBEGA1UEAwwKdWsucGhwLm5ldDCCASIwDQYJKoZIhvcNAQEB
BQADggEPADCCAQoCggEBAKzKRXj0jVBzRwolFn7Ej0MR2kE6Q36IBCEiDLhquSYR
Lh1spR0XudSVmRot/Wvz2PawApX4P6qj57scBQ6KL4ULKvSndCZ7F1tdQjEqogYp
n/L8oBhP1dgyDonsewG/PucxC+3Aqzcl3w5Pg7qE+zad42khP7t9TjFAMxc+PxC+
2as5ZCDJBwfxksCyCQfFWx7eB7p39vGy63k3Izv+UKTZEhbSdT721kb91oXkecpE
EFhihfVYMGMEtC7u2JLSxdkRhWYSMqVCvI2syYsLAUUNH2kgqQF00j2Iddhg3oMA
IiqhpC/n2slHVhp56WE1TsrGC/JgqIvQK9AT4LRxFb8CAwEAAaOCAQkwggEFMAkG
A1UdEwQCMAAwEQYJYIZIAYb4QgEBBAQDAgZAMDMGCWCGSAGG+EIBDQQmFiRPcGVu
U1NMIEdlbmVyYXRlZCBTZXJ2ZXIgQ2VydGlmaWNhdGUwHQYDVR0OBBYEFJK58uJe
Lv8WDOR8TTLUcSxO1zCyMGwGA1UdIwRlMGOAFOPK44Eacedv7HbR2Igcbew+4kUa
oUekRTBDMQswCQYDVQQGEwJHQjEQMA4GA1UECAwHRW5nbGFuZDEQMA4GA1UECgwH
UEhQLm5ldDEQMA4GA1UEAwwHcGhwLm5ldIICEAAwDgYDVR0PAQH/BAQDAgWgMBMG
A1UdJQQMMAoGCCsGAQUFBwMBMA0GCSqGSIb3DQEBCwUAA4ICAQDHayU795hFnQNj
fuYV21sEmkSjgtp6X4rV9JfoCp8U2gieL4mizoCPx9Q8HYaAf98hPYTofGUaCSd+
Xlzd8lhLt9GCU+BsCxGtJocrjOQDhyhkioN8iirQRTtJpRVC6a4RCBGpenOD7Z7C
Z32uGXohzFuigP/J8/SXBdHrlpNSa03iEkkisPR46mbGj06lFVOFHJDNKA3CnQwM
3VfqvZt0ksZi/gAOol8dtrAd3k5JBfJ2BtqsPbycEGAhsGrTK/MeqiFcO8QZiXpN
qf0wZzOMFZJ4HqTiHs4TMMQaDK8c4qfR0l1OE224ijcB5NlqMjGAZabMfHgNZcl7
fYPX+POsOMaqubv98uoC0PCK8NCTyfB4V/el72EEoVfwKYOxm3eYXBEE2ZNyIci6
YKYhNa9e2k+cFueYMztV06HTGgkcHcSJATP+3ISTRx3tj1BPmc4O4WAMEMx1E0gg
PaVrBVAylGzt8kaMaOQMBImpsALSfutq6+KtQiu0OTGS3yVUGamV4AyRjuwF1/ZA
kZbjmNEGsf9d2rzS89ckds24QUx0zrfJ56p7lRvyVK/pML7iadv8dUH3fKDDDerD
oocLjOjNxFGN9Woz+kfidA8Siu0zsfQ6CLPlaQrVAVQH4iMuCZraqMc3TqAiUKRj
iHKp6FFrRZmY8W8HEKHv98uGofn+3g==
-----END CERTIFICATE-----
PEM;

$key = openssl_pkey_get_private($pem);
$pub = openssl_pkey_get_details($key)['key'];
$empty = '';

var_dump(openssl_x509_verify($cert, $pub));
var_dump(openssl_x509_verify($cert, $key));
var_dump(openssl_x509_check_private_key($cert, $key));
$other = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
var_dump(openssl_x509_check_private_key($cert, $other));
while (openssl_error_string() !== false);

$out = '';
var_dump(openssl_x509_export($cert, $out));
var_dump($out === $cert);
$alines = explode("\n", $out);
var_dump($alines[0], $alines[count($alines) - 2]);

$tmp = sys_get_temp_dir() . '/php-rs-x509-' . getmypid() . '.pem';
var_dump(openssl_x509_export_to_file($cert, $tmp));
// a bare path is not loaded; only the file:// scheme is treated as a file
var_dump(@openssl_x509_read($tmp));
$read = openssl_x509_read('file://' . $tmp);
var_dump($read instanceof OpenSSLCertificate, openssl_x509_verify($read, $pub));
unlink($tmp);
var_dump(@openssl_x509_read('/nonexistent/cert.pem'));
// a private key is not a certificate
var_dump(@openssl_x509_read($pem));
while (openssl_error_string() !== false);
var_dump(openssl_x509_read($cert) instanceof OpenSSLCertificate);
var_dump(openssl_x509_export($read, $out));
var_dump($out === $cert);
"#)
        .check(r#"int(0)

Warning: openssl_x509_verify(): Don't know how to get public key from this private key in Standard input code on line 72
int(-1)
bool(true)
bool(false)
bool(true)
bool(false)
string(27) "-----BEGIN CERTIFICATE-----"
string(25) "-----END CERTIFICATE-----"
bool(true)
bool(false)
bool(true)
int(0)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
"#.as_bytes(), 0);
}
