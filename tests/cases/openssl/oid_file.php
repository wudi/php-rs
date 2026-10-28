<?php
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
