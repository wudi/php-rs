<?php
// gmp_random_* seeded output matches GMP's MT19937 stream exactly
gmp_random_seed(42);
echo gmp_strval(gmp_random_bits(64)), "\n";
echo gmp_strval(gmp_random_bits(200)), "\n";
echo gmp_strval(gmp_random_range(0, 1000000)), "\n";
gmp_random_seed(0);
echo gmp_strval(gmp_random_bits(128)), "\n";
gmp_random_seed(1);
echo gmp_strval(gmp_random_bits(128)), "\n";
// reseeding replays the same stream
gmp_random_seed(7);
$a = gmp_random_range(10, 20);
gmp_random_seed(7);
var_dump(gmp_random_range(10, 20) == $a);
var_dump(gmp_cmp($a, 10) >= 0, gmp_cmp($a, 20) <= 0);
var_dump(gmp_strval(gmp_random_bits(0)));
var_dump(gmp_strval(gmp_random_range(5, 5)));
