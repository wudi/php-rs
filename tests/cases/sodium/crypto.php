<?php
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
