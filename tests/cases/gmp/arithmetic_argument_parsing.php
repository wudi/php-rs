<?php
// requires: gmp
foreach ([2.0, 2.5, PHP_FLOAT_MAX, "21", new RuntimeException('invalid exponent')] as $exponent) {
    try {
        var_dump((string) gmp_powm(3, $exponent, 13));
    } catch (TypeError | ValueError $error) {
        echo $error->getMessage(), PHP_EOL;
    }
}
try {
    gmp_powm(3, new RuntimeException('invalid exponent'), []);
} catch (TypeError $error) {
    echo $error->getMessage(), PHP_EOL;
}
var_dump(gmp_cmp(gmp_import(123), gmp_import("123")));
