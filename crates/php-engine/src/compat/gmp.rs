#[test]
fn arithmetic() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"0: 9131 10
0: -9131 -10
0: -9131 10
1: 9132 -113
1: -9131 -10
1: -9131 10
2: 9131 10
2: -9132 113
2: -9132 -113
string(1) "2"
string(1) "1"
string(1) "2"
string(7) "1123246"
string(7) "1123000"
string(9) "138144129"
string(1) "5"
string(1) "0"
string(1) "0"
string(1) "4"
string(1) "4"
bool(false)
string(1) "0"
string(1) "6"
string(2) "12"
string(1) "9"

Warning: Undefined array key 0 in /case.php on line 15

Warning: Undefined array key 1 in /case.php on line 15

Warning: Undefined array key 2 in /case.php on line 15

Deprecated: gmp_strval(): Passing null to parameter #1 ($num) of type GMP|string|int is deprecated in /case.php on line 16

Deprecated: gmp_strval(): Passing null to parameter #1 ($num) of type GMP|string|int is deprecated in /case.php on line 16

Deprecated: gmp_strval(): Passing null to parameter #1 ($num) of type GMP|string|int is deprecated in /case.php on line 16
string(1) "0"
string(1) "0"
string(1) "0"
string(1) "6"
string(2) "10"
string(2) "-1"
gmp_div_q(): Argument #2 ($num2) Division by zero
gmp_mod(): Argument #2 ($num2) Modulo by zero
Modulo by zero
Division by zero
"#.as_bytes(),
        0,
    );
}

#[test]
fn arithmetic_argument_parsing() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(1) "9"

Deprecated: Implicit conversion from float 2.5 to int loses precision in /case.php on line 5
string(1) "9"
gmp_powm(): Argument #2 ($exponent) must be of type GMP|string|int, float given
string(1) "1"
gmp_powm(): Argument #2 ($exponent) must be of type GMP|string|int, RuntimeException given
gmp_powm(): Argument #2 ($exponent) must be of type GMP|string|int, RuntimeException given
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn arithmetic_argument_strict() {
    super::assert_php(
        r#"<?php
// requires: gmp
declare(strict_types=1);

foreach ([2, 2.0, '2', true] as $exponent) {
    try {
        var_dump((string) gmp_powm(3, $exponent, 13));
    } catch (TypeError $error) {
        echo $error->getMessage(), PHP_EOL;
    }
}
var_dump((string) (new ReflectionFunction('gmp_powm'))->getParameters()[1]->getType());
"#,
        r#"string(1) "9"
gmp_powm(): Argument #2 ($exponent) must be of type GMP|string|int, float given
string(1) "9"
gmp_powm(): Argument #2 ($exponent) must be of type GMP|string|int, true given
string(14) "GMP|string|int"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn bitops() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(2) "f0"
string(4) "f0ff"
string(5) "-f0f1"
string(5) "-f0f1"
int(8)
int(8)
int(0)
int(4)
int(-1)
string(1) "8"
bool(true)
bool(false)
string(1) "0"
string(2) "31"
string(31) "1267650600228229401496703205376"
string(2) "31"
string(2) "39"
bool(true)
bool(false)
bool(true)
bool(false)
string(2) "10"
string(1) "0"
string(10) "0102030405"
string(9) "102030405"
string(10) "0102030405"
string(5) "10203"
int(-1)
int(0)
int(1)
int(1)
int(1)
int(0)
int(-1)
int(0)
int(-1)
string(2) "-5"
string(1) "5"
string(4) "1009"
string(1) "3"
int(2)
int(0)
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::assert_php(
        r#"<?php
// argument validation: types, order, strict types
function t($label, $f) {
    try { $r = $f(); echo $label, " => ", is_object($r) ? "GMP:" . gmp_strval($r) : var_export($r, true), "\n"; }
    catch (Throwable $e) { echo $label, " => ", get_class($e), ": ", $e->getMessage(), "\n"; }
}
t("array", fn() => gmp_add([], 1));
t("array arg2", fn() => gmp_add(1, []));
t("both arrays", fn() => gmp_add([], []));
t("null", fn() => gmp_add(null, 1));
t("bool", fn() => gmp_add(true, 2));
t("float", fn() => gmp_add(1.9, 2));
t("string float", fn() => gmp_add("1e3", 0));
t("powm exp negative", fn() => gmp_powm(2, gmp_init(-1), 5));
t("powm arg2 array", fn() => gmp_powm(1, [], 5));
t("powm arg3 array", fn() => gmp_powm(1, 2, []));
t("pow arg2 negative", fn() => gmp_pow(2, -1));
t("fact negative", fn() => gmp_fact(-1));
t("sqrt negative", fn() => gmp_sqrt(-1));
t("sqrtrem negative", fn() => gmp_sqrtrem(-1));
t("root negative", fn() => gmp_root(-8, 3));
t("div mode bad", fn() => gmp_div_q(10, 3, 7));
t("strval base bad", fn() => gmp_strval(10, 100));
t("import size 0", fn() => gmp_import("ab", 0));
t("import order", fn() => gmp_import("ab", 1, GMP_LSW_FIRST | GMP_MSW_FIRST));
t("testbit negative", fn() => gmp_testbit(10, -1));
t("scan start negative", fn() => gmp_scan0(10, -1));
t("binomial k negative", fn() => gmp_binomial(5, -1));
t("random_range", fn() => gmp_random_range(5, 1));
t("random_bits", fn() => gmp_random_bits(-1));
"#,
        r#"array => TypeError: gmp_add(): Argument #1 ($num1) must be of type GMP|string|int, array given
array arg2 => TypeError: gmp_add(): Argument #2 ($num2) must be of type GMP|string|int, array given
both arrays => TypeError: gmp_add(): Argument #1 ($num1) must be of type GMP|string|int, array given

Deprecated: gmp_add(): Passing null to parameter #1 ($num1) of type GMP|string|int is deprecated in /case.php on line 10
null => GMP:1
bool => GMP:3

Deprecated: Implicit conversion from float 1.9 to int loses precision in /case.php on line 12
float => GMP:3
string float => ValueError: gmp_add(): Argument #1 ($num1) is not an integer string
powm exp negative => ValueError: gmp_powm(): Argument #2 ($exponent) must be greater than or equal to 0
powm arg2 array => TypeError: gmp_powm(): Argument #2 ($exponent) must be of type GMP|string|int, array given
powm arg3 array => TypeError: gmp_powm(): Argument #3 ($modulus) must be of type GMP|string|int, array given
pow arg2 negative => ValueError: gmp_pow(): Argument #2 ($exponent) must be greater than or equal to 0
fact negative => ValueError: gmp_fact(): Argument #1 ($num) must be greater than or equal to 0
sqrt negative => ValueError: gmp_sqrt(): Argument #1 ($num) must be greater than or equal to 0
sqrtrem negative => ValueError: gmp_sqrtrem(): Argument #1 ($num) must be greater than or equal to 0
root negative => GMP:-2
div mode bad => ValueError: gmp_div_q(): Argument #3 ($rounding_mode) must be one of GMP_ROUND_ZERO, GMP_ROUND_PLUSINF, or GMP_ROUND_MINUSINF
strval base bad => ValueError: gmp_strval(): Argument #2 ($base) must be between 2 and 62, or -2 and -36
import size 0 => ValueError: gmp_import(): Argument #2 ($word_size) must be greater than or equal to 1
import order => ValueError: gmp_import(): Argument #3 ($flags) cannot use multiple word order options
testbit negative => ValueError: gmp_testbit(): Argument #2 ($index) must be between 0 and 2147483647 * 64
scan start negative => ValueError: gmp_scan0(): Argument #2 ($start) must be between 0 and 2147483647 * 64
binomial k negative => ValueError: gmp_binomial(): Argument #2 ($k) must be greater than or equal to 0
random_range => ValueError: gmp_random_range(): Argument #1 ($min) must be less than argument #2 ($maximum)
random_bits => ValueError: gmp_random_bits(): Argument #1 ($bits) must be between 1 and 2147483647
"#.as_bytes(),
        0,
    );
}

#[test]
fn init_strval() {
    super::assert_php(
        r#"<?php
// gmp_init/gmp_strval: base inference, prefixes, whitespace, errors
var_dump(gmp_strval(gmp_init("0x1f")), gmp_strval(gmp_init("0b101")), gmp_strval(gmp_init("0o17")));
var_dump(gmp_strval(gmp_init("  42  ")), gmp_strval(gmp_init("-0x10")));
var_dump(gmp_strval(gmp_init("ff", 16)), gmp_strval(gmp_init("zz", 36)));
var_dump(gmp_strval(gmp_init(255), 2), gmp_strval(gmp_init(255), -16), gmp_strval(gmp_init(-255), 36));
var_dump(gmp_strval(gmp_init(0), 62), gmp_strval(gmp_init(61), 62));
var_dump(gmp_intval(gmp_init("9223372036854775808")));
var_dump(gmp_intval(gmp_init("-9223372036854775809")));
var_dump((int) gmp_init("9223372036854775808"), (bool) gmp_init(0), (float) gmp_init(3));
try { gmp_init("abc"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { gmp_init("12", 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { gmp_strval(gmp_init(1), 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"string(2) "31"
string(1) "5"
string(2) "15"
string(2) "42"
string(3) "-16"
string(3) "255"
string(4) "1295"
string(8) "11111111"
string(2) "FF"
string(3) "-73"
string(1) "0"
string(1) "z"
int(0)
int(-1)
int(0)
bool(false)
float(3)
gmp_init(): Argument #1 ($num) is not an integer string
gmp_init(): Argument #2 ($base) must be 0 or between 2 and 62
gmp_strval(): Argument #2 ($base) must be between 2 and 62, or -2 and -36
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn object() {
    super::assert_php(
        r#"<?php
// the GMP object itself: dynamic properties, clone, serialize round trips
$n = gmp_init(0);
$n->{1} = 123;
var_dump($n);
$s = serialize($n);
var_dump($s);
var_dump(unserialize($s));
$m = gmp_init(13);
$m->foo = "bar";
var_dump(serialize($m));
var_dump(unserialize(serialize($m)));
var_dump(unserialize('C:3:"GMP":15:{s:2:"42";a:0:{}}'));
var_dump(unserialize('O:3:"GMP":2:{i:0;s:2:"2a";i:1;a:1:{s:3:"foo";s:3:"bar";}}'));
try { unserialize('O:3:"GMP":0:{}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('O:3:"GMP":1:{i:0;s:0:"";}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('O:3:"GMP":2:{i:0;s:1:"0";i:1;i:0;}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('C:3:"GMP":0:{}'); } catch (Exception $e) { var_dump($e->getMessage()); }
try { unserialize('C:3:"GMP":9:{s:2:"42";}'); } catch (Exception $e) { var_dump($e->getMessage()); }
// clone keeps the value, and the copy is independent
$c = clone $m;
$c->foo = "changed";
var_dump($c->foo, $m->foo, $c == $m);
// dynamic properties affect var_dump but not the number
var_dump(gmp_strval($m));
// class-level facts
var_dump(get_class(gmp_init(1)), gmp_init(1) instanceof GMP);
var_dump(new GMP(7) == gmp_init(7));
"#,
        r#"
Deprecated: Creation of dynamic property GMP::$1 is deprecated in /case.php on line 4
object(GMP)#1 (2) {
  ["1"]=>
  int(123)
  ["num"]=>
  string(1) "0"
}
string(46) "O:3:"GMP":2:{i:0;s:1:"0";i:1;a:1:{i:1;i:123;}}"

Deprecated: Creation of dynamic property GMP::$1 is deprecated in /case.php on line 8
object(GMP)#2 (2) {
  [1]=>
  int(123)
  ["num"]=>
  string(1) "0"
}

Deprecated: Creation of dynamic property GMP::$foo is deprecated in /case.php on line 10
string(56) "O:3:"GMP":2:{i:0;s:1:"d";i:1;a:1:{s:3:"foo";s:3:"bar";}}"

Deprecated: Creation of dynamic property GMP::$foo is deprecated in /case.php on line 12
object(GMP)#3 (2) {
  ["foo"]=>
  string(3) "bar"
  ["num"]=>
  string(2) "13"
}
object(GMP)#3 (1) {
  ["num"]=>
  string(2) "42"
}

Deprecated: Creation of dynamic property GMP::$foo is deprecated in /case.php on line 14
object(GMP)#3 (2) {
  ["foo"]=>
  string(3) "bar"
  ["num"]=>
  string(2) "42"
}
string(28) "Could not unserialize number"
string(28) "Could not unserialize number"
string(32) "Could not unserialize properties"
string(28) "Could not unserialize number"
string(32) "Could not unserialize properties"
string(7) "changed"
string(3) "bar"
bool(true)
string(2) "13"
string(3) "GMP"
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn operators() {
    super::assert_php(
        r#"<?php
// operator overloading: arithmetic, bitwise, shifts, pow, comparison, casts
$n = gmp_init(42);
var_dump($n + 1, $n - 50, $n * 2, $n / 5, $n % 5, $n ** 2);
var_dump(1 + $n, 50 - $n, 2 * $n, 100 / $n);
var_dump($n | 1, $n & 0xf, $n ^ 0xff, ~$n, $n << 3, $n >> 2);
var_dump(-$n, +$n);
var_dump($n == 42, $n == "42", $n < 43, $n <=> 42, $n <=> "100");
var_dump((string) $n, (int) $n, (float) $n, (bool) $n);
var_dump(gmp_init(0) == 0, (bool) gmp_init(0), (bool) gmp_init(-1));
var_dump("12" + gmp_init(30), 2.5 + gmp_init(1));
$s = gmp_init("123456789012345678901234567890");
var_dump($s + 1, $s * $s, ($s ** 2) == $s * $s);
var_dump(array_sum([gmp_init(1), gmp_init(2), 3]));
var_dump(gmp_strval($n + 0.0));
try { $n + ""; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $n + null; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $n + []; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { $n << -1; } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { $n ** -1; } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"object(GMP)#2 (1) {
  ["num"]=>
  string(2) "43"
}
object(GMP)#3 (1) {
  ["num"]=>
  string(2) "-8"
}
object(GMP)#4 (1) {
  ["num"]=>
  string(2) "84"
}
object(GMP)#5 (1) {
  ["num"]=>
  string(1) "8"
}
object(GMP)#6 (1) {
  ["num"]=>
  string(1) "2"
}
object(GMP)#7 (1) {
  ["num"]=>
  string(4) "1764"
}
object(GMP)#7 (1) {
  ["num"]=>
  string(2) "43"
}
object(GMP)#6 (1) {
  ["num"]=>
  string(1) "8"
}
object(GMP)#5 (1) {
  ["num"]=>
  string(2) "84"
}
object(GMP)#4 (1) {
  ["num"]=>
  string(1) "2"
}
object(GMP)#4 (1) {
  ["num"]=>
  string(2) "43"
}
object(GMP)#5 (1) {
  ["num"]=>
  string(2) "10"
}
object(GMP)#6 (1) {
  ["num"]=>
  string(3) "213"
}
object(GMP)#7 (1) {
  ["num"]=>
  string(3) "-43"
}
object(GMP)#3 (1) {
  ["num"]=>
  string(3) "336"
}
object(GMP)#2 (1) {
  ["num"]=>
  string(2) "10"
}
object(GMP)#2 (1) {
  ["num"]=>
  string(3) "-42"
}
object(GMP)#3 (1) {
  ["num"]=>
  string(2) "42"
}
bool(true)
bool(true)
bool(true)
int(0)
int(-1)
string(2) "42"
int(42)
float(42)
bool(true)
bool(true)
bool(false)
bool(true)

Deprecated: Implicit conversion from float 2.5 to int loses precision in /case.php on line 11
object(GMP)#2 (1) {
  ["num"]=>
  string(2) "42"
}
object(GMP)#7 (1) {
  ["num"]=>
  string(1) "3"
}
object(GMP)#2 (1) {
  ["num"]=>
  string(30) "123456789012345678901234567891"
}
object(GMP)#3 (1) {
  ["num"]=>
  string(59) "15241578753238836750495351562536198787501905199875019052100"
}
bool(true)
int(6)
string(2) "42"

Fatal error: Uncaught ValueError: Number is not an integer string in /case.php:16
Stack trace:
#0 {main}
  thrown in /case.php on line 16
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn random() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"14473358198731295417
817884179327921569481942345118524885705772301216601072321223
574297
92160925607247986302707131059874529387
8107495780344974429259089362403440955
bool(true)
bool(true)
bool(true)

Fatal error: Uncaught ValueError: gmp_random_bits(): Argument #1 ($bits) must be between 1 and 2147483647 in /case.php:17
Stack trace:
#0 /case.php(17): gmp_random_bits(0)
#1 {main}
  thrown in /case.php on line 17
"#.as_bytes(),
        255,
    );
}
