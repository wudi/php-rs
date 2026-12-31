#[cfg(feature = "ext-openssl")]
#[test]
fn ciphers() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(44) "TQlDnnF/vANaEbzhSf9C3AanSfvlnUu4jAEvCdQ1z1M="
bool(true)
int(32)
string(64) "4d09439e717fbc035a11bce149ff42dc06a749fbe59d4bb88c012f09d435cf53"
string(30) "the quick brown fox jumps over"
string(44) "zqnP3snXVH9m3y9NGPgU9NlvgPjN1mTKGAZg6S+lB/Y="
string(30) "the quick brown fox jumps over"
int(16)
string(16) "exactly sixteen!"
int(30)
int(16)
string(30) "the quick brown fox jumps over"
string(8) "66b9537b"
int(16)
string(4) "data"
bool(false)
int(16)
int(0)
int(32)
bool(true)
bool(false)
string(44) "LUn/gbtTvXQGR7voBazr4nO/JZyuskZgh7cNA3g/LFw="
string(44) "5pF/MupqnXk2jL5JDOrs9Dzq2DliZCLiyzGiu/9bfoA="
string(44) "GzLzwGBMrbf/M7gX4GIYn0ExWgCfagFEwQXmkMrPSgY="
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn csr() {
    super::assert_php(
        r#"<?php
// requires: openssl
// csr_new / csr_get_subject / csr_export / csr_sign with a fixed key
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
$dn = [
    'countryName' => 'GB',
    'stateOrProvinceName' => 'England',
    'localityName' => 'London',
    'organizationName' => 'PHP.net',
    'organizationalUnitName' => 'openssl',
    'commonName' => 'uk.php.net',
    'emailAddress' => 'a@b.c',
];
$csr = openssl_csr_new($dn, $key, ['digest_alg' => 'sha256']);
var_dump($csr instanceof OpenSSLCertificateSigningRequest);
var_dump(openssl_csr_get_subject($csr));
var_dump(openssl_csr_get_subject($csr, false));
$csrout = '';
var_dump(openssl_csr_export($csr, $csrout), strlen($csrout));
$l = explode("\n", $csrout);
var_dump($l[0], $l[count($l) - 2]);
var_dump(md5(base64_decode(implode('', array_slice($l, 1, -2)))));
var_dump(preg_replace('/\s+/', '', openssl_pkey_get_details(openssl_csr_get_public_key($csr))['key']) === preg_replace('/\s+/', '', openssl_pkey_get_details($key)['key']));
var_dump(openssl_csr_get_public_key($csr) instanceof OpenSSLAsymmetricKey);

// sign: self-signed with a fixed serial
$cert = openssl_csr_sign($csr, null, $key, 30, ['digest_alg' => 'sha256'], 1234);
var_dump($cert instanceof OpenSSLCertificate);
$info = openssl_x509_parse($cert);
var_dump($info['serialNumber'], $info['version'], $info['signatureTypeSN']);
var_dump($info['subject'] === $info['issuer']);
var_dump($info['subject']);
var_dump(openssl_x509_verify($cert, openssl_pkey_get_details($key)['key']));
var_dump(openssl_x509_check_private_key($cert, $key));

// hex serial
$c2 = openssl_csr_sign($csr, null, $key, 1, ['digest_alg' => 'sha1'], '0x7b');
$i2 = openssl_x509_parse($c2);
var_dump($i2['serialNumber'], $i2['serialNumberHex'], $i2['signatureTypeSN']);
// libcrypto's a2i_ASN1_INTEGER rejects non-hex input and overlong strings
var_dump(@openssl_csr_sign($csr, null, $key, 1, ['digest_alg' => 'sha1'], 0, 'DEADBEEG'));
var_dump(@openssl_csr_sign($csr, null, $key, 1, ['digest_alg' => 'sha1'], 0, '0xDEADBEEF'));
var_dump(@openssl_csr_sign($csr, null, $key, 1, ['digest_alg' => 'sha1'], 0, str_repeat('FF', 101)));
// default serial is random; only the type is stable
$c3 = openssl_csr_sign($csr, null, $key, 1);
var_dump(is_int(openssl_x509_parse($c3)['serialNumber']));

function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
t(fn() => openssl_csr_sign($csr, null, $key, -1));
t(fn() => openssl_csr_sign($csr, null, $key, 99999));
t(fn() => @openssl_csr_sign($csr, null, $key, 1, ['digest_alg' => 'nope']));
t(fn() => @openssl_csr_new($dn, 'not a key'));
t(fn() => @openssl_csr_sign('not a csr', null, $key, 1));
while (openssl_error_string() !== false);
var_dump(@openssl_csr_new([], $key));
while (openssl_error_string() !== false);
"#,
        r#"bool(true)
array(7) {
  ["C"]=>
  string(2) "GB"
  ["ST"]=>
  string(7) "England"
  ["L"]=>
  string(6) "London"
  ["O"]=>
  string(7) "PHP.net"
  ["OU"]=>
  string(7) "openssl"
  ["CN"]=>
  string(10) "uk.php.net"
  ["emailAddress"]=>
  string(5) "a@b.c"
}
array(7) {
  ["countryName"]=>
  string(2) "GB"
  ["stateOrProvinceName"]=>
  string(7) "England"
  ["localityName"]=>
  string(6) "London"
  ["organizationName"]=>
  string(7) "PHP.net"
  ["organizationalUnitName"]=>
  string(7) "openssl"
  ["commonName"]=>
  string(10) "uk.php.net"
  ["emailAddress"]=>
  string(5) "a@b.c"
}
bool(true)
int(1037)
string(35) "-----BEGIN CERTIFICATE REQUEST-----"
string(33) "-----END CERTIFICATE REQUEST-----"
string(32) "a5afa9e62659c228a8cd16c0d8f12c9f"
bool(true)
bool(true)
bool(true)
string(4) "1234"
int(2)
string(10) "RSA-SHA256"
bool(true)
array(7) {
  ["C"]=>
  string(2) "GB"
  ["ST"]=>
  string(7) "England"
  ["L"]=>
  string(6) "London"
  ["O"]=>
  string(7) "PHP.net"
  ["OU"]=>
  string(7) "openssl"
  ["CN"]=>
  string(10) "uk.php.net"
  ["emailAddress"]=>
  string(5) "a@b.c"
}
int(1)
bool(true)

Fatal error: Uncaught TypeError: openssl_csr_sign(): Argument #6 ($serial) must be of type int, string given in /case.php:67
Stack trace:
#0 /case.php(67): openssl_csr_sign(Object(OpenSSLCertificateSigningRequest), NULL, Object(SensitiveParameterValue), 1, Array, '0x7b')
#1 {main}
  thrown in /case.php on line 67
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn digest() {
    super::assert_php(
        r#"<?php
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
"#,
        b"string(64) \"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\"\nstring(40) \"a9993e364706816aba3e25717850c26c9cd0d89d\"\nstring(32) \"900150983cd24fb0d6963f7d28e17f72\"\nbool(true)\nbool(false)\nbool(false)\nstring(16) \"c,(\x12\xe4mF\x04\x10+\xa7a\x8e\x9dm}\"\nstring(64) \"6e88be8bad7eae9d9e10aa061224034fed48d03fcbad968b56006784539d5214\"\nint(64)\nbool(false)\nint(16)\n\nFatal error: Uncaught ValueError: openssl_random_pseudo_bytes(): Argument #1 ($length) must be greater than 0 in /case.php:15\nStack trace:\n#0 /case.php(15): openssl_random_pseudo_bytes(0)\n#1 {main}\n  thrown in /case.php on line 15\n",
        255,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn errors() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(1)
int(2)
int(4)
int(0)
int(1)
int(2)
int(3)
bool(true)
int(1)
int(2)
int(7)
int(1)
int(4)
int(3)
int(1)
int(2)
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn export_to_file() {
    super::assert_php(
        r#"<?php
// requires: openssl
// php_openssl_check_path refuses a path expand_filepath cannot fit, with the
// php_verror "func(arg_name): msg" wording, before any open is attempted.
$long = str_repeat('a', 10000);
$key = openssl_pkey_new(['private_key_type' => OPENSSL_KEYTYPE_RSA, 'private_key_bits' => 1024]);
var_dump(openssl_pkey_export_to_file($key, $long));
$csr = openssl_csr_new(['commonName' => 'x'], $key);
var_dump(openssl_csr_export_to_file($csr, $long));
$cert = openssl_csr_sign($csr, null, $key, 1, ['digest_alg' => 'sha256']);
var_dump(openssl_x509_export_to_file($cert, $long));
// zval_try_get_string: a throwing __toString aborts the key array conversion, and the
// caller suppresses its own warning while an exception is pending
class StrFail
{
    public function __toString(): string
    {
        throw new Error('create a leak');
    }
}
try {
    openssl_pkey_export_to_file(["", new StrFail], "doesnotmatter");
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"
Warning: openssl_pkey_export_to_file(output_filename): must be a valid file path in /case.php on line 7
bool(false)

Warning: openssl_csr_export_to_file(output_filename): must be a valid file path in /case.php on line 9
bool(false)

Warning: openssl_x509_export_to_file(output_filename): must be a valid file path in /case.php on line 11
bool(false)
create a leak
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn objects() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(20) "OpenSSLAsymmetricKey"
bool(true)
bool(false)
bool(false)
array(0) {
}
string(32) "OpenSSLCertificateSigningRequest"
bool(false)
bool(true)
bool(false)
array(0) {
}
string(18) "OpenSSLCertificate"
bool(false)
bool(false)
bool(true)
array(0) {
}
Exception: Serialization of 'OpenSSLAsymmetricKey' is not allowed
Exception: Serialization of 'OpenSSLCertificate' is not allowed
Error: Trying to clone an uncloneable object of class OpenSSLAsymmetricKey
Error: Trying to clone an uncloneable object of class OpenSSLCertificate
Error: Cannot directly construct OpenSSLAsymmetricKey, use openssl_pkey_new() instead
Error: Cannot directly construct OpenSSLCertificate, use openssl_x509_read() instead
Error: Cannot directly construct OpenSSLCertificateSigningRequest, use openssl_csr_new() instead
TypeError: openssl_x509_parse(): Argument #1 ($certificate) must be of type OpenSSLCertificate|string, OpenSSLAsymmetricKey given
TypeError: openssl_csr_get_subject(): Argument #1 ($csr) must be of type OpenSSLCertificateSigningRequest|string, OpenSSLAsymmetricKey given
TypeError: openssl_pkey_get_details(): Argument #1 ($key) must be of type OpenSSLAsymmetricKey, OpenSSLCertificate given
TypeError: openssl_x509_fingerprint(): Argument #1 ($certificate) must be of type OpenSSLCertificate|string, OpenSSLCertificateSigningRequest given

Warning: openssl_sign(): Supplied key param cannot be coerced into a private key in /case.php on line 27
bool(false)
bool(false)
bool(false)
bool(false)
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn pkey_derive() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(20) "OpenSSLAsymmetricKey"
string(20) "OpenSSLAsymmetricKey"
array(4) {
  [0]=>
  string(4) "bits"
  [1]=>
  string(3) "key"
  [2]=>
  string(6) "x25519"
  [3]=>
  string(4) "type"
}
int(253)
int(4)
int(32)
bool(true)
int(32)
bool(false)
bool(false)
bool(false)
bool(true)
int(56)
string(9) "secp384r1"
int(384)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn rsa_encrypt() {
    // OpenSSL 3.2 introduced implicit rejection for invalid PKCS#1 padding.
    let version = crate::builtins::phpinfo::openssl_library_version();
    let rejected = if version.starts_with("OpenSSL 3.0.") || version.starts_with("OpenSSL 3.1.") {
        "bool(false)\n"
    } else {
        "bool(true)\n"
    };
    super::assert_php(
        r#"<?php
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
"#,
        [r#"bool(true)
int(128)
bool(true)
string(19) "the quick brown fox"

Warning: openssl_public_encrypt(): Don't know how to get public key from this private key in /case.php on line 13

Warning: openssl_public_encrypt(): key parameter is not a valid public key in /case.php on line 13
bool(false)
int(0)
bool(false)
string(19) "the quick brown fox"
bool(true)
int(128)
bool(true)
string(19) "the quick brown fox"
bool(false)
bool(true)
int(128)
bool(true)
string(19) "the quick brown fox"
bool(false)
bool(false)

Warning: openssl_public_encrypt(): Don't know how to get public key from this private key in /case.php on line 32

Warning: openssl_public_encrypt(): key parameter is not a valid public key in /case.php on line 32
bool(false)

Warning: openssl_public_decrypt(): Don't know how to get public key from this private key in /case.php on line 33

Warning: openssl_public_decrypt(): key parameter is not a valid public key in /case.php on line 33
bool(false)
bool(false)
"#, rejected].concat().as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn seal_open() {
    super::assert_php(
        r#"<?php
// requires: openssl
// openssl_seal / openssl_open: hybrid encryption to one and two recipients
$key = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$pub = openssl_pkey_get_details($key)['key'];
$data = str_repeat('the quick brown fox ', 20);

$sealed = '';
$ekeys = [];
$iv = '';
$len = openssl_seal($data, $sealed, $ekeys, [$pub], 'aes-128-cbc', $iv);
var_dump($len === strlen($sealed), is_string($sealed), count($ekeys), strlen($iv));
$opened = '';
var_dump(openssl_open($sealed, $opened, $ekeys[0], $key, 'aes-128-cbc', $iv));
var_dump($opened === $data);

// an explicitly passed null iv is allowed for seal (it is filled in)
$s6 = '';
$e6 = [];
$iv6 = null;
var_dump(openssl_seal($data, $s6, $e6, [$pub], 'aes-128-cbc', $iv6) === strlen($s6), strlen($iv6));

// two recipients: either private key opens it
$k2 = openssl_pkey_new(['private_key_bits' => 1024, 'private_key_type' => OPENSSL_KEYTYPE_RSA]);
$pub2 = openssl_pkey_get_details($k2)['key'];
$sealed2 = '';
$ekeys2 = [];
$iv2 = '';
var_dump(openssl_seal($data, $sealed2, $ekeys2, [$pub, $pub2], 'aes-256-cbc', $iv2) === strlen($sealed2));
var_dump(count($ekeys2));
$o = '';
var_dump(openssl_open($sealed2, $o, $ekeys2[1], $k2, 'aes-256-cbc', $iv2), $o === $data);
$o = '';
var_dump(openssl_open($sealed2, $o, $ekeys2[0], $key, 'aes-256-cbc', $iv2), $o === $data);
$o = '';
var_dump(@openssl_open($sealed2, $o, $ekeys2[1], $key, 'aes-256-cbc', $iv2));
while (openssl_error_string() !== false);

function t($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
// bad iv length
var_dump(@openssl_open($sealed, $o, $ekeys[0], $key, 'aes-128-cbc', 'short'));
// unknown cipher
var_dump(@openssl_seal($data, $s7, $e7, [$pub], 'nope'));
var_dump(@openssl_open($sealed, $o, $ekeys[0], $key, 'nope', $iv));
while (openssl_error_string() !== false);
// omitted iv is a ValueError for seal and open
t(fn() => openssl_seal($data, $s8, $e8, [$pub], 'aes-128-cbc'));
t(fn() => openssl_open($sealed, $o, $ekeys[0], $key, 'aes-128-cbc'));
t(fn() => openssl_seal($data, $s9, $e9, [], 'aes-128-cbc', $iv));
t(fn() => openssl_seal($data, $s9, $e9, ['not a key'], 'aes-128-cbc', $iv));
while (openssl_error_string() !== false);
"#,
        r#"bool(true)
bool(true)
int(1)
int(16)
bool(true)
bool(true)
bool(true)
int(16)
bool(true)
int(2)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
ValueError: openssl_seal(): Argument #6 ($iv) cannot be null for the chosen cipher algorithm
ValueError: openssl_open(): Argument #6 ($iv) cannot be null for the chosen cipher algorithm
ValueError: openssl_seal(): Argument #4 ($public_key) must not be empty

Warning: openssl_seal(): Not a public key (1th member of pubkeys) in /case.php on line 52
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn spki() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(true)
string(6) "SPKAC="

Warning: openssl_spki_verify(): Unable to decode supplied SPKAC in /case.php on line 10
bool(false)
bool(true)
string(16) "challenge string"
bool(true)
bool(true)
bool(true)
string(0) ""
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-openssl")]
#[test]
fn x509_parse() {
    // Code signing is present on the 3.5 and 4.1 reference builds. The
    // authority serial remains hexadecimal throughout the 3.x series.
    let version = crate::builtins::phpinfo::openssl_library_version();
    let mut expected = r#"int(2)
string(4) "4099"
string(4) "1003"
string(40) "/C=GB/ST=England/O=PHP.net/CN=uk.php.net"
array(4) {
  ["C"]=>
  string(2) "GB"
  ["ST"]=>
  string(7) "England"
  ["O"]=>
  string(7) "PHP.net"
  ["CN"]=>
  string(10) "uk.php.net"
}
array(5) {
  ["C"]=>
  string(2) "GB"
  ["ST"]=>
  string(7) "England"
  ["O"]=>
  string(7) "PHP.net"
  ["OU"]=>
  string(7) "openssl"
  ["CN"]=>
  string(7) "php.net"
}
string(13) "180114183632Z"
string(13) "260402183632Z"
int(1515954992)
int(1775154992)
string(10) "RSA-SHA256"
string(23) "sha256WithRSAEncryption"
int(668)
array(10) {
  [1]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(9) "sslclient"
  }
  [2]=>
  array(3) {
    [0]=>
    bool(true)
    [1]=>
    bool(false)
    [2]=>
    string(9) "sslserver"
  }
  [3]=>
  array(3) {
    [0]=>
    bool(true)
    [1]=>
    bool(false)
    [2]=>
    string(11) "nssslserver"
  }
  [4]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(9) "smimesign"
  }
  [5]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(12) "smimeencrypt"
  }
  [6]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(7) "crlsign"
  }
  [7]=>
  array(3) {
    [0]=>
    bool(true)
    [1]=>
    bool(true)
    [2]=>
    string(3) "any"
  }
  [8]=>
  array(3) {
    [0]=>
    bool(true)
    [1]=>
    bool(false)
    [2]=>
    string(10) "ocsphelper"
  }
  [9]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(13) "timestampsign"
  }
  [10]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(8) "codesign"
  }
}
array(7) {
  ["basicConstraints"]=>
  string(8) "CA:FALSE"
  ["nsCertType"]=>
  string(10) "SSL Server"
  ["nsComment"]=>
  string(36) "OpenSSL Generated Server Certificate"
  ["subjectKeyIdentifier"]=>
  string(59) "92:B9:F2:E2:5E:2E:FF:16:0C:E4:7C:4D:32:D4:71:2C:4E:D7:30:B2"
  ["authorityKeyIdentifier"]=>
  string(123) "keyid:E3:CA:E3:81:1A:71:E7:6F:EC:76:D1:D8:88:1C:6D:EC:3E:E2:45:1A
DirName:/C=GB/ST=England/O=PHP.net/CN=php.net
serial:4096"
  ["keyUsage"]=>
  string(35) "Digital Signature, Key Encipherment"
  ["extendedKeyUsage"]=>
  string(29) "TLS Web Server Authentication"
}
array(16) {
  [0]=>
  string(4) "name"
  [1]=>
  string(7) "subject"
  [2]=>
  string(4) "hash"
  [3]=>
  string(6) "issuer"
  [4]=>
  string(7) "version"
  [5]=>
  string(12) "serialNumber"
  [6]=>
  string(15) "serialNumberHex"
  [7]=>
  string(9) "validFrom"
  [8]=>
  string(7) "validTo"
  [9]=>
  string(16) "validFrom_time_t"
  [10]=>
  string(14) "validTo_time_t"
  [11]=>
  string(15) "signatureTypeSN"
  [12]=>
  string(15) "signatureTypeLN"
  [13]=>
  string(16) "signatureTypeNID"
  [14]=>
  string(8) "purposes"
  [15]=>
  string(10) "extensions"
}
array(16) {
  ["name"]=>
  string(40) "/C=GB/ST=England/O=PHP.net/CN=uk.php.net"
  ["subject"]=>
  array(4) {
    ["countryName"]=>
    string(2) "GB"
    ["stateOrProvinceName"]=>
    string(7) "England"
    ["organizationName"]=>
    string(7) "PHP.net"
    ["commonName"]=>
    string(10) "uk.php.net"
  }
  ["hash"]=>
  string(8) "f9891ec4"
  ["issuer"]=>
  array(5) {
    ["countryName"]=>
    string(2) "GB"
    ["stateOrProvinceName"]=>
    string(7) "England"
    ["organizationName"]=>
    string(7) "PHP.net"
    ["organizationalUnitName"]=>
    string(7) "openssl"
    ["commonName"]=>
    string(7) "php.net"
  }
  ["version"]=>
  int(2)
  ["serialNumber"]=>
  string(4) "4099"
  ["serialNumberHex"]=>
  string(4) "1003"
  ["validFrom"]=>
  string(13) "180114183632Z"
  ["validTo"]=>
  string(13) "260402183632Z"
  ["validFrom_time_t"]=>
  int(1515954992)
  ["validTo_time_t"]=>
  int(1775154992)
  ["signatureTypeSN"]=>
  string(10) "RSA-SHA256"
  ["signatureTypeLN"]=>
  string(23) "sha256WithRSAEncryption"
  ["signatureTypeNID"]=>
  int(668)
  ["purposes"]=>
  array(10) {
    [1]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(10) "SSL client"
    }
    [2]=>
    array(3) {
      [0]=>
      bool(true)
      [1]=>
      bool(false)
      [2]=>
      string(10) "SSL server"
    }
    [3]=>
    array(3) {
      [0]=>
      bool(true)
      [1]=>
      bool(false)
      [2]=>
      string(19) "Netscape SSL server"
    }
    [4]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(14) "S/MIME signing"
    }
    [5]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(17) "S/MIME encryption"
    }
    [6]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(11) "CRL signing"
    }
    [7]=>
    array(3) {
      [0]=>
      bool(true)
      [1]=>
      bool(true)
      [2]=>
      string(11) "Any Purpose"
    }
    [8]=>
    array(3) {
      [0]=>
      bool(true)
      [1]=>
      bool(false)
      [2]=>
      string(11) "OCSP helper"
    }
    [9]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(18) "Time Stamp signing"
    }
    [10]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(12) "Code signing"
    }
  }
  ["extensions"]=>
  array(7) {
    ["basicConstraints"]=>
    string(8) "CA:FALSE"
    ["nsCertType"]=>
    string(10) "SSL Server"
    ["nsComment"]=>
    string(36) "OpenSSL Generated Server Certificate"
    ["subjectKeyIdentifier"]=>
    string(59) "92:B9:F2:E2:5E:2E:FF:16:0C:E4:7C:4D:32:D4:71:2C:4E:D7:30:B2"
    ["authorityKeyIdentifier"]=>
    string(123) "keyid:E3:CA:E3:81:1A:71:E7:6F:EC:76:D1:D8:88:1C:6D:EC:3E:E2:45:1A
DirName:/C=GB/ST=England/O=PHP.net/CN=php.net
serial:4096"
    ["keyUsage"]=>
    string(35) "Digital Signature, Key Encipherment"
    ["extendedKeyUsage"]=>
    string(29) "TLS Web Server Authentication"
  }
}
string(64) "32ab8e90270972afec52af2a0360822323f2fd3482dc7ad19dfbf41906d3b9aa"
string(40) "bacc8cc37a8e269ebcde39b29cb44a612e06a05d"
int(32)

Fatal error: Uncaught ArgumentCountError: openssl_x509_fingerprint() expects at most 3 arguments, 4 given in /case.php:51
Stack trace:
#0 /case.php(51): openssl_x509_fingerprint('-----BEGIN CERT...', 'md5', false, Array)
#1 {main}
  thrown in /case.php on line 51
"#.to_owned();
    if version.starts_with("OpenSSL 3.") {
        expected = expected
            .replace("string(123) \"keyid:", "string(124) \"keyid:")
            .replace("serial:4096", "serial:10:00");
    }
    if version.starts_with("OpenSSL 3.0.") {
        expected = expected
            .replace("array(10) {", "array(9) {")
            .replace(
                r#"  [10]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    string(8) "codesign"
  }
"#,
                "",
            )
            .replace(
                r#"    [10]=>
    array(3) {
      [0]=>
      bool(false)
      [1]=>
      bool(false)
      [2]=>
      string(12) "Code signing"
    }
"#,
                "",
            );
    }
    super::assert_php(
        r#"<?php
// requires: openssl
// openssl_x509_parse on a fixed certificate (php-src ext/openssl/tests/sni_server.pem)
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

$info = openssl_x509_parse($cert);
var_dump($info['version'], $info['serialNumber'], $info['serialNumberHex']);
var_dump($info['name']);
var_dump($info['subject'], $info['issuer']);
var_dump($info['validFrom'], $info['validTo']);
var_dump($info['validFrom_time_t'], $info['validTo_time_t']);
var_dump($info['signatureTypeSN'], $info['signatureTypeLN'], $info['signatureTypeNID']);
var_dump($info['purposes']);
var_dump($info['extensions']);
var_dump(array_keys($info));
var_dump(openssl_x509_parse($cert, false));
var_dump(openssl_x509_fingerprint($cert, 'sha256'));
var_dump(openssl_x509_fingerprint($cert, 'sha1'));
var_dump(strlen(openssl_x509_fingerprint($cert, 'sha256', true)));
var_dump(openssl_x509_fingerprint($cert, 'md5', false, ['fingerprint_hash' => 'nope']));
var_dump(@openssl_x509_parse('not a cert'));
var_dump(@openssl_x509_parse(''));
while (openssl_error_string() !== false);
var_dump(openssl_x509_read($cert) instanceof OpenSSLCertificate);
var_dump(get_class(openssl_x509_read($cert)));
"#,
        expected.as_bytes(),
        255,
    );
}
