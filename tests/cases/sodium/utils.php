<?php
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
