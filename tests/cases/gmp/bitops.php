<?php
// bit operations, scanning, popcount, import/export, roots
$a = gmp_init("0xf0f0", 16);
var_dump(gmp_strval(gmp_and($a, 0xff), 16), gmp_strval(gmp_or($a, 0xf), 16), gmp_strval(gmp_xor($a, -1), 16));
var_dump(gmp_strval(gmp_com($a), 16), gmp_popcount($a), gmp_hamdist($a, 0));
var_dump(gmp_scan0($a, 0), gmp_scan1($a, 0), gmp_scan1(gmp_init(0), 5));
$b = gmp_init(0);
gmp_setbit($b, 3);
var_dump(gmp_strval($b), gmp_testbit($b, 3), gmp_testbit($b, 4));
gmp_clrbit($b, 3);
var_dump(gmp_strval($b));
var_dump(gmp_strval(gmp_sqrt(gmp_init(1000))), gmp_strval(gmp_pow(2, 100)));
[$r, $rem] = gmp_sqrtrem(gmp_init(1000));
var_dump(gmp_strval($r), gmp_strval($rem));
var_dump(gmp_perfect_square(gmp_init(144)), gmp_perfect_square(gmp_init(145)));
var_dump(gmp_perfect_power(gmp_init(125)), gmp_perfect_power(gmp_init(126)));
var_dump(gmp_strval(gmp_root(gmp_init(1000), 3)), gmp_strval(gmp_rootrem(gmp_init(1000), 3)[1]));
// import/export round trip, both word orders
$bytes = gmp_export(gmp_init("0x0102030405"));
var_dump(bin2hex($bytes));
var_dump(gmp_strval(gmp_import($bytes), 16));
var_dump(bin2hex(gmp_export(gmp_init("0x0102030405"), 1, GMP_MSW_FIRST | GMP_BIG_ENDIAN)));
var_dump(gmp_strval(gmp_import("\x01\x02\x03", 1, GMP_MSW_FIRST | GMP_BIG_ENDIAN), 16));
// signs and symbols
var_dump(gmp_sign(gmp_init(-5)), gmp_sign(gmp_init(0)), gmp_sign(gmp_init(7)));
var_dump(gmp_jacobi(3, 11), gmp_legendre(3, 11), gmp_kronecker(2, 4));
var_dump(gmp_cmp(3, 4), gmp_cmp("10", gmp_init(10)), gmp_cmp(-1, 0));
var_dump(gmp_strval(gmp_neg(gmp_init(5))), gmp_strval(gmp_abs(gmp_init(-5))));
var_dump(gmp_strval(gmp_nextprime(gmp_init(1000))), gmp_strval(gmp_nextprime(gmp_init(2))));
var_dump(gmp_prob_prime(gmp_init(97)), gmp_prob_prime(gmp_init(100)), gmp_prob_prime(gmp_init("1000000007")));
