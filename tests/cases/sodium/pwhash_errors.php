<?php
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
