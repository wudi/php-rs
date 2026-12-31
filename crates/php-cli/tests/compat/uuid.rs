//! Observations from PHP 8.5 with the uuid 1.3.0 extension under -n.

#[test]
fn basic() {
    super::Case::new("uuid/basic.php", r#"<?php
var_dump(uuid_is_valid("1b4e28ba-2fa1-11d2-883f-b9a761bde3fb"));
var_dump(uuid_is_valid("1B4E28BA-2FA1-11D2-883F-B9A761BDE3FB"));
var_dump(uuid_is_valid("ffffffff-ffff-ffff-ffff-ffffffffffff"));
var_dump(uuid_is_valid("foobar"));
var_dump(uuid_is_valid("1b4e28ba2fa111d2883fb9a761bde3fb"));
var_dump(uuid_is_valid("{1b4e28ba-2fa1-11d2-883f-b9a761bde3fb}"));

$nil = "00000000-0000-0000-0000-000000000000";
var_dump(uuid_is_null($nil));
var_dump(uuid_is_null("b691c99c-7fc5-11d8-9fa8-00065b896488"));
var_dump(uuid_type($nil), uuid_variant($nil));
var_dump(uuid_type("b691c99c-7fc5-11d8-9fa8-00065b896488") === UUID_TYPE_TIME);
var_dump(uuid_type("878b258c-a9f1-467c-8e1d-47d79ca2c01b") === UUID_TYPE_RANDOM);
var_dump(uuid_variant("b691c99c-7fc5-11d8-9fa8-00065b896488"));

echo uuid_compare($nil, "878b258c-a9f1-467c-8e1d-47d79ca2c01b"), "\n";
echo uuid_compare("878b258c-a9f1-467c-8e1d-47d79ca2c01b", $nil), "\n";
echo uuid_compare($nil, $nil), "\n";

var_dump(uuid_time("b691c99c-7fc5-11d8-9fa8-00065b896488"));
var_dump(strtolower(uuid_mac("b691c99c-7fc5-11d8-9fa8-00065b896488")));

$bin = uuid_parse("61616161-6161-6161-6161-616161616161");
var_dump($bin);
var_dump(uuid_unparse($bin));
var_dump(uuid_unparse("aaaaaaaaaaaaaaaa"));

echo uuid_generate_md5("6ba7b810-9dad-11d1-80b4-00c04fd430c8", "www.example.com"), "\n";
echo uuid_generate_sha1("6ba7b810-9dad-11d1-80b4-00c04fd430c8", "www.example.com"), "\n";

$u = uuid_create();
var_dump(uuid_is_valid($u), uuid_type($u) === UUID_TYPE_RANDOM, uuid_variant($u) === UUID_VARIANT_DCE);
$t = uuid_create(UUID_TYPE_TIME);
var_dump(uuid_type($t) === UUID_TYPE_TIME, uuid_variant($t) === UUID_VARIANT_DCE);
var_dump(strlen(uuid_mac($t)) === 12);
$v6 = uuid_create(UUID_TYPE_TIME_V6);
var_dump(uuid_type($v6) === UUID_TYPE_TIME_V6);
$v7 = uuid_create(UUID_TYPE_TIME_V7);
var_dump(uuid_type($v7) === UUID_TYPE_TIME_V7);

var_dump(UUID_VARIANT_NCS, UUID_VARIANT_DCE, UUID_VARIANT_MICROSOFT, UUID_VARIANT_OTHER);
var_dump(UUID_TYPE_DEFAULT, UUID_TYPE_TIME, UUID_TYPE_MD5, UUID_TYPE_SHA1, UUID_TYPE_NULL, UUID_TYPE_INVALID);
"#)
        .check(r#"bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
int(-1)
int(-1)
bool(true)
bool(true)
int(1)
-1
1
0
int(1080374815)
string(12) "00065b896488"
string(16) "aaaaaaaaaaaaaaaa"
string(36) "61616161-6161-6161-6161-616161616161"
string(36) "61616161-6161-6161-6161-616161616161"
5df41881-3aed-3515-88a7-2f4a814cf09e
2ed6657d-e927-568b-95e1-2665a8aea6a2
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(0)
int(1)
int(2)
int(3)
int(0)
int(1)
int(3)
int(5)
int(-1)
int(-42)
"#.as_bytes(), 0);
}

#[test]
fn errors() {
    super::Case::new(
        "uuid/errors.php",
        r#"<?php
try {
    uuid_compare("bad", "00000000-0000-0000-0000-000000000000");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_compare("00000000-0000-0000-0000-000000000000", "bad");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_is_null("xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_generate_md5("not a uuid", "foo");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_generate_sha1("not a uuid", "foo");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_type("nope");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_variant("nope");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_time("878b258c-a9f1-467c-8e1d-47d79ca2c01b");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_mac("878b258c-a9f1-467c-8e1d");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_parse("nope");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_unparse("short");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_create(99);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    uuid_create(3);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"uuid_compare(): Argument #1 ($uuid1) UUID expected
uuid_compare(): Argument #2 ($uuid2) UUID expected
uuid_is_null(): Argument #1 ($uuid) UUID expected
uuid_generate_md5(): Argument #1 ($uuid_ns) UUID expected
uuid_generate_sha1(): Argument #1 ($uuid_ns) UUID expected
uuid_type(): Argument #1 ($uuid) UUID expected
uuid_variant(): Argument #1 ($uuid) UUID expected
uuid_time(): Argument #1 ($uuid) UUID DCE TIME expected
uuid_mac(): Argument #1 ($uuid) UUID DCE TIME expected
uuid_parse(): Argument #1 ($uuid) UUID expected
uuid_unparse(): Argument #1 ($uuid) UUID expected
uuid_create(): Argument #1 ($uuid_type) Unknown/invalid UUID type '99'
uuid_create(): Argument #1 ($uuid_type) Unknown/invalid UUID type '3'
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parse() {
    super::Case::new("uuid/parse.php", r#"<?php
var_dump(uuid_is_valid("1b4e28ba-2fa1-11d2-883f-b9a761bde3fb\0trailing"));
var_dump(uuid_unparse(uuid_parse("1B4E28BA-2FA1-11D2-883F-B9A761BDE3FB")));
var_dump(uuid_is_valid("1b4e28ba-2fa1-11d2-883f-b9a761bde3fb "));
var_dump(uuid_compare("00000000-0000-0000-0000-000000000001", "00000000-0000-0000-0000-000000000010"));

$ns = uuid_parse("6ba7b810-9dad-11d1-80b4-00c04fd430c8");
var_dump(uuid_generate_md5(uuid_unparse($ns), "foo") === uuid_generate_md5(uuid_unparse($ns), "foo"));
var_dump(uuid_type(uuid_generate_md5(uuid_unparse($ns), "foo")) === UUID_TYPE_MD5);
var_dump(uuid_type(uuid_generate_sha1(uuid_unparse($ns), "foo")) === UUID_TYPE_SHA1);
"#)
        .check(r#"bool(true)
string(36) "1b4e28ba-2fa1-11d2-883f-b9a761bde3fb"
bool(false)
int(-1)
bool(true)
bool(true)
bool(true)
"#.as_bytes(), 0);
}
