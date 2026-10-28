<?php
// arithmetic, division rounding modes, modulo, powm, invert
$a = gmp_init(1123123);
$b = gmp_init(123);
foreach ([0, 1, 2] as $mode) {
    echo $mode, ": ", gmp_strval(gmp_div_q($a, $b, $mode)), " ", gmp_strval(gmp_div_r($a, $b, $mode)), "\n";
    echo $mode, ": ", gmp_strval(gmp_div_q(-$a, $b, $mode)), " ", gmp_strval(gmp_div_r(-$a, $b, $mode)), "\n";
    echo $mode, ": ", gmp_strval(gmp_div_q($a, -$b, $mode)), " ", gmp_strval(gmp_div_r($a, -$b, $mode)), "\n";
}
var_dump(gmp_strval(gmp_mod(-10, 3)), gmp_strval(gmp_mod(10, -3)), gmp_strval(gmp_mod(-10, -3)));
var_dump(gmp_strval(gmp_add($a, $b)), gmp_strval(gmp_sub($a, $b)), gmp_strval(gmp_mul($a, $b)));
var_dump(gmp_strval(gmp_powm(-5, 11, 10)), gmp_strval(gmp_powm(2, 0, 1)), gmp_strval(gmp_powm(3, 4, -9)));
var_dump(gmp_strval(gmp_invert(3, 11)), gmp_strval(gmp_invert(3, -11)), gmp_invert(2, 4), gmp_strval(gmp_invert(1, 1)));
var_dump(gmp_strval(gmp_gcd(48, 18)), gmp_strval(gmp_lcm(4, 6)), gmp_strval(gmp_divexact(45, 5)));
[$g, $s, $t] = gmp_gcdext(240, 46);
var_dump(gmp_strval($g), gmp_strval($s), gmp_strval($t));
var_dump(gmp_strval(gmp_binomial(-3, 2)), gmp_strval(gmp_binomial(5, 2)), gmp_strval(gmp_binomial(-1, 5)));
try { gmp_div_q(1, 0); } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
try { gmp_mod(1, 0); } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
try { gmp_powm(2, 1, 0); } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
try { gmp_invert(1, 0); } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
