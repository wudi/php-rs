<?php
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
var_dump(sodium_crypto_aead_aes256gcm_is_available());
var_dump(strlen(sodium_crypto_aead_aegis128l_keygen()), strlen(sodium_crypto_aead_aegis256_keygen()));
