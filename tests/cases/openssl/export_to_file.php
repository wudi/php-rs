<?php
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
