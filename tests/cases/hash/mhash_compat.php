<?php
// ext/hash mhash compatibility layer (PHP_MHASH_BC): ids map to hash_algos
// names, results are raw, and the constants are deprecated since 8.5
var_dump(mhash_count());
var_dump(bin2hex(mhash(MHASH_MD5, "abc")));
var_dump(bin2hex(mhash(MHASH_CRC32B, "abc")));
var_dump(bin2hex(mhash(MHASH_SHA1, "abc", "key")));
var_dump(mhash(4, "abc"));
var_dump(mhash(133, "abc"));
var_dump(mhash_get_hash_name(MHASH_TIGER));
var_dump(mhash_get_hash_name(4));
var_dump(mhash_get_block_size(MHASH_HAVAL192));
var_dump(mhash_get_block_size(4));
var_dump(bin2hex(mhash_keygen_s2k(MHASH_MD5, "password", "salt", 16)));
try {
    mhash_keygen_s2k(MHASH_MD5, "p", "s", 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
