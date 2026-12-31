#[test]
fn basic() {
    super::assert_php(
        r#"<?php
// hash(): algorithm set, raw output, options, hmac, pbkdf2, hkdf, context
var_dump(hash('md5', 'abc'));
var_dump(bin2hex(hash('sha256', 'abc', true)));
var_dump(hash('murmur3c', 'abc'));
var_dump(hash('murmur3a', 'abc', false, ['seed' => 1234]));
var_dump(hash('xxh3', 'abc', false, ['seed' => 1234]));
var_dump(hash('xxh64', 'abc'));
var_dump(hash_hmac('sha256', 'data', 'key'));
var_dump(hash_pbkdf2('sha1', 'password', 'salt', 2, 20));
var_dump(bin2hex(hash_hkdf('sha256', 'ikm', 16, 'info', 'salt')));
var_dump(hash_equals('abc', 'abc'), hash_equals('abc', 'abd'));
$ctx = hash_init('md5');
hash_update($ctx, 'a');
$copy = hash_copy($ctx);
hash_update($ctx, 'bc');
var_dump(hash_final($ctx), hash_final($copy));
var_dump(count(hash_algos()), count(hash_hmac_algos()));
try { hash('nope', 'x'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { hash_hmac('crc32b', 'x', 'k'); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { hash_equals(1, 'x'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"string(32) "900150983cd24fb0d6963f7d28e17f72"
string(64) "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
string(32) "75cdc6d1a2b006a5a2b006a5a2b006a5"
string(8) "e6260426"
string(16) "46c2b737aa478658"
string(16) "44bc2cf5ad770999"
string(64) "5031fe3d989c6d1537a013fa6e739da23463fdaec3b70137d828e36ace221bd0"
string(20) "ea6c014dc72d6f8ccd1e"
string(32) "fe8f9615d2374c0d17f77d1aeaf408c2"
bool(true)
bool(false)
string(32) "900150983cd24fb0d6963f7d28e17f72"
string(32) "0cc175b9c0f1b6a831c399e269772661"
int(60)
int(44)
hash(): Argument #1 ($algo) must be a valid hashing algorithm
hash_hmac(): Argument #1 ($algo) must be a valid cryptographic hashing algorithm
hash_equals(): Argument #1 ($known_string) must be of type string, int given
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn hashcontext_unserialize_bad_memsize() {
    super::assert_php(
        r#"<?php
// an xxh32/xxh64 context blob whose memsize exceeds `mem` is rejected with
// CONTEXT_VALIDATION_FAILURE (-2000)
foreach ([
    'O:11:"HashContext":5:{i:0;s:5:"xxh32";i:1;i:0;i:2;a:12:{i:0;i:0;i:1;i:0;i:2;i:606290984;i:3;i:-2048144777;i:4;i:0;i:5;i:1640531535;i:6;i:0;i:7;i:0;i:8;i:0;i:9;i:0;i:10;i:30;i:11;i:0;}i:3;i:2;i:4;a:0:{}}',
    'O:11:"HashContext":5:{i:0;s:5:"xxh64";i:1;i:0;i:2;a:22:{i:0;i:0;i:1;i:0;i:2;i:6;i:3;i:2;i:4;i:8;i:5;i:9;i:6;i:0;i:7;i:0;i:8;i:1;i:9;i:5;i:10;i:0;i:11;i:0;i:12;i:0;i:13;i:0;i:14;i:0;i:15;i:0;i:16;i:0;i:17;i:0;i:18;i:70;i:19;i:0;i:20;i:0;i:21;i:0;}i:3;i:2;i:4;a:0:{}}',
] as $str) {
    try {
        $hash = unserialize($str);
        hash_update($hash, '');
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
        b"Incomplete or ill-formed serialization data (\"xxh32\" code -2000)\nIncomplete or ill-formed serialization data (\"xxh64\" code -2000)\n",
        0,
    );
}

#[test]
fn mhash_compat() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"
Deprecated: Function mhash_count() is deprecated since 8.1 in /case.php on line 4
int(41)

Deprecated: Constant MHASH_MD5 is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 5

Deprecated: Function mhash() is deprecated since 8.1 in /case.php on line 5
string(32) "900150983cd24fb0d6963f7d28e17f72"

Deprecated: Constant MHASH_CRC32B is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 6

Deprecated: Function mhash() is deprecated since 8.1 in /case.php on line 6
string(8) "352441c2"

Deprecated: Constant MHASH_SHA1 is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 7

Deprecated: Function mhash() is deprecated since 8.1 in /case.php on line 7
string(40) "4fd0b215276ef12f2b3e4c8ecac2811498b656fc"

Deprecated: Function mhash() is deprecated since 8.1 in /case.php on line 8
bool(false)

Deprecated: Function mhash() is deprecated since 8.1 in /case.php on line 9
bool(false)

Deprecated: Constant MHASH_TIGER is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 10

Deprecated: Function mhash_get_hash_name() is deprecated since 8.1 in /case.php on line 10
string(5) "TIGER"

Deprecated: Function mhash_get_hash_name() is deprecated since 8.1 in /case.php on line 11
bool(false)

Deprecated: Constant MHASH_HAVAL192 is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 12

Deprecated: Function mhash_get_block_size() is deprecated since 8.1 in /case.php on line 12
int(24)

Deprecated: Function mhash_get_block_size() is deprecated since 8.1 in /case.php on line 13
bool(false)

Deprecated: Constant MHASH_MD5 is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 14

Deprecated: Function mhash_keygen_s2k() is deprecated since 8.1 in /case.php on line 14
string(32) "626cab462d0ec4eacc809ffc36d716ce"

Deprecated: Constant MHASH_MD5 is deprecated since 8.5, as the mhash*() functions were deprecated in /case.php on line 16

Deprecated: Function mhash_keygen_s2k() is deprecated since 8.1 in /case.php on line 16
mhash_keygen_s2k(): Argument #4 ($length) must be a greater than 0
"#.as_bytes(),
        0,
    );
}
