#[cfg(feature = "ext-sodium")]
#[test]
fn crypto() {
    super::assert_php(
        r#"<?php
// secretbox, box, sign, stream, aead, auth, shorthash, generichash (fixed vectors)
$key = str_repeat("k", SODIUM_CRYPTO_SECRETBOX_KEYBYTES);
$nonce = str_repeat("n", SODIUM_CRYPTO_SECRETBOX_NONCEBYTES);
$c = sodium_crypto_secretbox("hello", $nonce, $key);
var_dump(sodium_bin2hex($c));
var_dump(sodium_crypto_secretbox_open($c, $nonce, $key));
var_dump(sodium_crypto_secretbox_open(substr($c, 0, 15), $nonce, $key));

$seed = str_repeat("s", SODIUM_CRYPTO_BOX_SEEDBYTES);
$kp = sodium_crypto_box_seed_keypair($seed);
var_dump(sodium_bin2hex($kp));
$kp2 = sodium_crypto_box_keypair_from_secretkey_and_publickey(
    sodium_crypto_box_secretkey($kp), sodium_crypto_box_publickey($kp));
var_dump($kp === $kp2);
$c = sodium_crypto_box("hi", $nonce, $kp);
var_dump(sodium_crypto_box_open($c, $nonce, $kp));
$sealed = sodium_crypto_box_seal("secret", sodium_crypto_box_publickey($kp));
var_dump(sodium_crypto_box_seal_open($sealed, $kp));
var_dump(sodium_crypto_box_seal_open($sealed . "x", $kp));

$sseed = str_repeat("d", SODIUM_CRYPTO_SIGN_SEEDBYTES);
$skp = sodium_crypto_sign_seed_keypair($sseed);
var_dump(sodium_bin2hex($skp));
$sm = sodium_crypto_sign("msg", sodium_crypto_sign_secretkey($skp));
var_dump(sodium_crypto_sign_open($sm, sodium_crypto_sign_publickey($skp)));
$sig = sodium_crypto_sign_detached("msg", sodium_crypto_sign_secretkey($skp));
var_dump(sodium_crypto_sign_verify_detached($sig, "msg", sodium_crypto_sign_publickey($skp)));
var_dump(sodium_crypto_sign_verify_detached($sig, "msx", sodium_crypto_sign_publickey($skp)));

$skey = str_repeat("q", SODIUM_CRYPTO_STREAM_KEYBYTES);
var_dump(sodium_bin2hex(sodium_crypto_stream(8, $nonce, $skey)));
var_dump(sodium_bin2hex(sodium_crypto_stream_xor("abcd", $nonce, $skey)));
$xkey = str_repeat("x", SODIUM_CRYPTO_STREAM_XCHACHA20_KEYBYTES);
$xnonce = str_repeat("i", SODIUM_CRYPTO_STREAM_XCHACHA20_NONCEBYTES);
var_dump(sodium_bin2hex(sodium_crypto_stream_xchacha20(8, $xnonce, $xkey)));
var_dump(sodium_bin2hex(sodium_crypto_stream_xchacha20_xor("abcd", $xnonce, $xkey)));
var_dump(sodium_bin2hex(sodium_crypto_stream_xchacha20_xor_ic("abcd", $xnonce, 1, $xkey)));

$akey = str_repeat("a", SODIUM_CRYPTO_AUTH_KEYBYTES);
$mac = sodium_crypto_auth("data", $akey);
var_dump(strlen($mac));
var_dump(sodium_crypto_auth_verify($mac, "data", $akey));
var_dump(sodium_crypto_auth_verify($mac, "datb", $akey));

$hkey = str_repeat("h", SODIUM_CRYPTO_SHORTHASH_KEYBYTES);
var_dump(sodium_bin2hex(sodium_crypto_shorthash("m", $hkey)));

var_dump(sodium_bin2hex(sodium_crypto_generichash("abc", "", 16)));
$st = sodium_crypto_generichash_init("", 16);
sodium_crypto_generichash_update($st, "a");
sodium_crypto_generichash_update($st, "bc");
var_dump(sodium_bin2hex(sodium_crypto_generichash_final($st)));
try { sodium_crypto_generichash("x", "", 15); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_generichash("x", "short"); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"string(42) "e6b47d009f1337480b1986d4bfcd3cf6a0ad3cb9fd"
string(5) "hello"
bool(false)
string(128) "b8512da3546661cb8e81ae0834dca3444166fe2b35b288821732ef692a236c8dc3c490800a4fa9abb5d55cc5578269e889fcb05fe2f1edbb9cd9fdc4a9c2014d"
bool(true)
string(2) "hi"
string(6) "secret"
bool(false)
string(192) "64646464646464646464646464646464646464646464646464646464646464642bc2800b3316e009209ffd757dab19ccf0ae84bc7ae90654e1e81712d270f6532bc2800b3316e009209ffd757dab19ccf0ae84bc7ae90654e1e81712d270f653"
string(3) "msg"
bool(true)
bool(false)
string(16) "3bdca78be624f29f"
string(8) "5abec4ef"
string(16) "27638a2bec244126"
string(8) "4601e94f"
string(8) "abc3d52f"
int(32)
bool(true)
bool(false)
string(16) "6b1a68cbf8213028"
string(32) "cf4ab791c62b8d2b2109c90275287816"
string(64) "cf4ab791c62b8d2b2109c90275287816a5938d7b7d8bb776759b75fdf97ccc6e"
unsupported output length
unsupported key length
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-sodium")]
#[test]
fn pwhash_errors() {
    super::assert_php(
        r#"<?php
// pwhash + error surfaces (fixed vectors where deterministic)
$salt = str_repeat("a", SODIUM_CRYPTO_PWHASH_SALTBYTES);
var_dump(sodium_bin2hex(sodium_crypto_pwhash(32, "pw", $salt, 3, 8192, SODIUM_CRYPTO_PWHASH_ALG_ARGON2I13)));
$sh = sodium_crypto_pwhash_str("pw", 3, 8192);
var_dump(strlen($sh));
var_dump(sodium_crypto_pwhash_str_verify($sh, "pw"));
var_dump(sodium_crypto_pwhash_str_verify($sh, "px"));
var_dump(sodium_crypto_pwhash_str_needs_rehash($sh, 3, 8192));
var_dump(sodium_crypto_pwhash_str_needs_rehash($sh, 4, 8192));
try { sodium_crypto_pwhash(32, "pw", $salt, SODIUM_CRYPTO_PWHASH_OPSLIMIT_INTERACTIVE, 1); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_pwhash(32, "pw", $salt, SODIUM_CRYPTO_PWHASH_OPSLIMIT_INTERACTIVE, 1, 99); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_pwhash(32, "pw", "short", 3, 8192); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_pwhash(0, "pw", $salt, 3, 8192); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_pwhash_str("pw", 1, 8192); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }

$ssalt = str_repeat("b", SODIUM_CRYPTO_PWHASH_SCRYPTSALSA208SHA256_SALTBYTES);
var_dump(strlen(sodium_crypto_pwhash_scryptsalsa208sha256(32, "pw", $ssalt, 524288, 16777216)));
$ssh = sodium_crypto_pwhash_scryptsalsa208sha256_str("pw", 524288, 16777216);
var_dump(strlen($ssh));
var_dump(sodium_crypto_pwhash_scryptsalsa208sha256_str_verify($ssh, "pw"));
var_dump(sodium_crypto_pwhash_scryptsalsa208sha256_str_verify("short", "pw"));

// exceptions carry no argument values in the trace
function do_memzero($x) { sodium_memzero($x); }
try { do_memzero(42); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_memzero(42); } catch (SodiumException $e) { echo $e->getTraceAsString(), "\n"; }
try { sodium_bin2hex(); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_shorthash(1, str_repeat("h", 16)); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"string(64) "2ed330f8a71b919bd4da11e5a9c8f67673293854a579c567c5e37f02fa4cb522"
int(93)
bool(true)
bool(false)
bool(false)
bool(true)
sodium_crypto_pwhash(): Argument #5 ($memlimit) must be greater than or equal to 8192
unsupported password hashing algorithm
sodium_crypto_pwhash(): Argument #3 ($salt) must be SODIUM_CRYPTO_PWHASH_SALTBYTES bytes long
sodium_crypto_pwhash(): Argument #1 ($length) must be greater than 0
int(32)
int(101)
bool(true)

Warning: wrong size for the hashed password in /case.php on line 22
bool(false)
a PHP string is required

Fatal error: Uncaught Error: sodium_memzero(): Argument #1 ($string) could not be passed by reference in /case.php:27
Stack trace:
#0 {main}
  thrown in /case.php on line 27
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-sodium")]
#[test]
fn stream_kx() {
    super::assert_php(
        r#"<?php
// secretstream, kx, kdf, scalarmult, ristretto255, aead (fixed-vector where deterministic)
$kp = sodium_crypto_kx_seed_keypair(str_repeat("s", SODIUM_CRYPTO_KX_SEEDBYTES));
$peer = sodium_crypto_kx_seed_keypair(str_repeat("p", SODIUM_CRYPTO_KX_SEEDBYTES));
$c = sodium_crypto_kx_client_session_keys($kp, sodium_crypto_kx_publickey($peer));
$s = sodium_crypto_kx_server_session_keys($peer, sodium_crypto_kx_publickey($kp));
var_dump($c[0] === $s[0] && $c[1] === $s[1]);
var_dump(strlen($c[0]), strlen($c[1]));
var_dump(strlen(sodium_crypto_kx_secretkey($kp)), strlen(sodium_crypto_kx_publickey($kp)));

$kdfkey = str_repeat("K", SODIUM_CRYPTO_KDF_KEYBYTES);
$ctx = "context1";
var_dump(sodium_bin2hex(sodium_crypto_kdf_derive_from_key(16, 0, $ctx, $kdfkey)));
try { sodium_crypto_kdf_derive_from_key(15, 0, $ctx, $kdfkey); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_crypto_kdf_derive_from_key(16, -1, $ctx, $kdfkey); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }

$n = str_repeat("2", SODIUM_CRYPTO_SCALARMULT_SCALARBYTES);
$p = sodium_crypto_scalarmult_base($n);
var_dump(sodium_bin2hex($p));
var_dump(sodium_bin2hex(sodium_crypto_scalarmult($n, $p)));

$r = sodium_crypto_core_ristretto255_from_hash(str_repeat("h", SODIUM_CRYPTO_CORE_RISTRETTO255_HASHBYTES));
var_dump(sodium_crypto_core_ristretto255_is_valid_point($r));
var_dump(sodium_bin2hex(sodium_crypto_core_ristretto255_add($r, $r)) === sodium_bin2hex(sodium_crypto_core_ristretto255_add($r, $r)));
$sc = sodium_crypto_core_ristretto255_scalar_reduce(str_repeat("s", 64));
var_dump(sodium_bin2hex(sodium_crypto_core_ristretto255_scalar_add($sc, str_repeat("\0", 32))) === sodium_bin2hex($sc));

$key = str_repeat("k", SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_KEYBYTES);
[$st, $header] = sodium_crypto_secretstream_xchacha20poly1305_init_push($key);
$e = sodium_crypto_secretstream_xchacha20poly1305_push($st, "m1", "", SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_MESSAGE);
$e2 = sodium_crypto_secretstream_xchacha20poly1305_push($st, "m2", "ad", SODIUM_CRYPTO_SECRETSTREAM_XCHACHA20POLY1305_TAG_FINAL);
$st2 = sodium_crypto_secretstream_xchacha20poly1305_init_pull($header, $key);
var_dump(sodium_crypto_secretstream_xchacha20poly1305_pull($st2, $e));
var_dump(sodium_crypto_secretstream_xchacha20poly1305_pull($st2, $e2, "ad"));
var_dump(sodium_crypto_secretstream_xchacha20poly1305_pull($st2, "short") === false);

foreach ([["chacha20poly1305", 8], ["chacha20poly1305_ietf", 12], ["xchacha20poly1305_ietf", 24]] as [$alg, $nlen]) {
    $fn = "sodium_crypto_aead_{$alg}_encrypt";
    $dn = "sodium_crypto_aead_{$alg}_decrypt";
    $k = str_repeat("A", 32);
    $npub = str_repeat("N", $nlen);
    $ct = $fn("plain", "ad", $npub, $k);
    var_dump($dn($ct, "ad", $npub, $k));
    var_dump($dn($ct, "ax", $npub, $k) === false);
}
// Availability depends on the CPU and the linked libsodium build.
var_dump(is_bool(sodium_crypto_aead_aes256gcm_is_available()));
var_dump(strlen(sodium_crypto_aead_aegis128l_keygen()), strlen(sodium_crypto_aead_aegis256_keygen()));
"#,
        r#"bool(false)
int(32)
int(32)
int(32)
int(32)
string(32) "3708ce52b3a308c04793fef6a8c47f8a"
sodium_crypto_kdf_derive_from_key(): Argument #1 ($subkey_length) must be greater than or equal to SODIUM_CRYPTO_KDF_BYTES_MIN
sodium_crypto_kdf_derive_from_key(): Argument #2 ($subkey_id) must be greater than or equal to 0
string(64) "59d9225473451efffe6b36dbcaefdbf7b1895de62084509a7f5b58bf01d06418"
string(64) "0d859737f380faf35a0008cb057090a6d82898927270fc3eba0b5b8e765e2126"
bool(true)
bool(true)
bool(true)
array(2) {
  [0]=>
  string(2) "m1"
  [1]=>
  int(0)
}
array(2) {
  [0]=>
  string(2) "m2"
  [1]=>
  int(3)
}
bool(true)
string(5) "plain"
bool(true)
string(5) "plain"
bool(true)
string(5) "plain"
bool(true)
bool(true)
int(16)
int(32)
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-sodium")]
#[test]
fn utils() {
    super::assert_php(
        r#"<?php
// utils: bin2hex/hex2bin/base64/pad/unpad/memzero/increment/add/compare
$bin = str_repeat("u", 32);
$hex = sodium_bin2hex($bin);
var_dump($hex === bin2hex($bin));
var_dump(sodium_hex2bin($hex) === $bin);
var_dump(sodium_hex2bin("00 11\n22", " \n") === hex2bin("001122"));
try { sodium_hex2bin("zz"); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }

foreach ([1, 5, 16, 17] as $v) {
    $b64 = sodium_bin2base64($bin, $v);
    var_dump(strlen($b64));
    var_dump(sodium_base642bin($b64, $v) === $bin);
}
try { sodium_bin2base64($bin, 2); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_base642bin("!!!", 1); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }

var_dump(bin2hex(sodium_pad('xyz', 16)));
var_dump(sodium_unpad(sodium_pad('xyz', 16), 16));
try { sodium_pad('xyz', 0); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
try { sodium_unpad('abc', 16); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }

$s = "\x01\x00\x00\x00";
sodium_increment($s);
var_dump(bin2hex($s));
sodium_add($s, "\xff\xff\xff\xff");
var_dump(bin2hex($s));
try { sodium_add($s, "short"); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
var_dump(sodium_compare("\x01", "\x02"), sodium_compare("\x02", "\x01"), sodium_compare("\x02", "\x02"));
var_dump(sodium_memcmp("a", "a"));
try { sodium_memcmp("a", "ab"); } catch (SodiumException $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"bool(true)
bool(true)
bool(true)
sodium_hex2bin(): Argument #1 ($string) must be a valid hexadecimal string
int(44)
bool(true)
int(44)
bool(true)

Fatal error: Uncaught SodiumException: sodium_bin2base64(): Argument #2 ($id) must be a valid base64 variant identifier in /case.php:11
Stack trace:
#0 /case.php(11): sodium_bin2base64()
#1 {main}
  thrown in /case.php on line 11
"#.as_bytes(),
        255,
    );
}
