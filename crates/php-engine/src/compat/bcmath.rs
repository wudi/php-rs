#[test]
fn divmod_powmod() {
    super::assert_php(
        r#"<?php
// bcdivmod / bcpowmod and their method forms
var_dump(bcdivmod("7", "2", 0));
var_dump(bcdivmod("-7", "2", 0));
var_dump(bcdivmod("7.5", "2", 1));
echo bcpowmod("4", "13", "497", 0), "\n";
echo bcpowmod("2", "10", "1000"), "\n";
$n = new BcMath\Number("7");
$d = $n->divmod("2");
var_dump($d[0]->value, $d[1]->value);
var_dump((string) $n->powmod("13", "497"));
"#,
        r#"array(2) {
  [0]=>
  string(1) "3"
  [1]=>
  string(1) "1"
}
array(2) {
  [0]=>
  string(2) "-3"
  [1]=>
  string(2) "-1"
}
array(2) {
  [0]=>
  string(1) "3"
  [1]=>
  string(3) "1.5"
}
445
24
string(1) "3"
string(1) "1"
string(2) "28"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::assert_php(
        r#"<?php
// error paths: bad input, division by zero, ZPP types (ext/bcmath)
function t(callable $f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
t(fn() => bcadd("abc", "1"));
t(fn() => bcadd("1", "1.2.3"));
t(fn() => bcdiv("1", "0"));
t(fn() => bcmod("1", "0"));
t(fn() => bcpow("0", "-1"));
t(fn() => bcpow("2", "1.5"));
t(fn() => bcsqrt("-1"));
t(fn() => bcpowmod("2", "10", "0"));
t(fn() => bcpowmod("2.5", "10", "3"));
t(fn() => bcscale(-1));
$n = new BcMath\Number("100.0000");
t(fn() => $n->powmod(1, 1));
t(fn() => $n->add([]));
t(fn() => $n->pow("1.5"));
t(fn() => $n + "a");
t(fn() => $n->__construct("5"));
t(fn() => new BcMath\Number("nope"));
// runtime ini_set of bcmath.scale
var_dump(ini_set("bcmath.scale", "2"), bcdiv("1", "8"));
var_dump(ini_set("bcmath.scale", "-2"), bcdiv("1", "8"));
"#,
        r#"ValueError: bcadd(): Argument #1 ($num1) is not well-formed
ValueError: bcadd(): Argument #2 ($num2) is not well-formed
DivisionByZeroError: Division by zero
DivisionByZeroError: Modulo by zero
DivisionByZeroError: Negative power of zero
ValueError: bcpow(): Argument #2 ($exponent) cannot have a fractional part
ValueError: bcsqrt(): Argument #1 ($num) must be greater than or equal to 0
DivisionByZeroError: Modulo by zero
ValueError: bcpowmod(): Argument #1 ($num) cannot have a fractional part
ValueError: bcscale(): Argument #1 ($scale) must be between 0 and 2147483647
object(BcMath\Number)#3 (2) {
  ["value"]=>
  string(1) "0"
  ["scale"]=>
  int(0)
}
TypeError: BcMath\Number::add(): Argument #1 ($num) must be of type int, string, or BcMath\Number, array given
ValueError: BcMath\Number::pow(): Argument #1 ($exponent) exponent cannot have a fractional part
ValueError: Right string operand cannot be converted to BcMath\Number
Error: Cannot modify readonly property BcMath\Number::$value
ValueError: BcMath\Number::__construct(): Argument #1 ($num) is not well-formed
string(1) "0"
string(4) "0.12"
bool(false)
string(4) "0.12"
"#.as_bytes(),
        0,
    );
}

#[test]
fn functions() {
    super::assert_php(
        r#"<?php
// bcadd/bcsub/bcmul/bcdiv/bcmod/bcpow/bcsqrt/bccomp scale rules (ext/bcmath)
echo bcadd("1.5", "2.25"), "\n";
echo bcadd("1.50", "2.25", 1), "\n";
echo bcsub("1.5", "2.25"), "\n";
echo bcmul("1.50", "2.5"), "\n";
echo bcmul("1.5", "2.5", 1), "\n";
echo bcdiv("1", "3", 5), "\n";
echo bcmod("7.5", "2.5"), "\n";
echo bcpow("1.50", "2"), "\n";
echo bcpow("2", "10", 0), "\n";
echo bcpow("-0.4", "-3", 6), "\n";
echo bcsqrt("2", 10), "\n";
echo bccomp("1.5", "1.50"), "\n";
echo bccomp("0.001", "-0.0011", 0), "\n";
// bcscale() reads and writes the running scale
echo bcscale(), "\n";
echo bcscale(3), "\n";
echo bcdiv("1", "8"), "\n";
echo bcscale(0), "\n";
"#,
        b"3\n3.7\n0\n3\n3.7\n0.33333\n0\n2\n1024\n-15.625000\n1.4142135623\n0\n0\n0\n0\n0.125\n3\n",
        0,
    );
}

#[test]
fn ini_scale() {
    super::assert_php(
        r#"<?php
// bcmath.scale INI is registered (PHP_INI_ALL) and rejects out-of-range values
var_dump(ini_get("bcmath.scale"), extension_loaded("bcmath"));
var_dump(ini_set("bcmath.scale", "5"), ini_get("bcmath.scale"), bcdiv("1", "3"));
var_dump(ini_set("bcmath.scale", "-1"), ini_get("bcmath.scale"));
var_dump(ini_set("bcmath.scale", "2147483648"), ini_get("bcmath.scale"));
var_dump(ini_get_all("bcmath")["bcmath.scale"]);
"#,
        r#"string(1) "0"
bool(true)
string(1) "0"
string(1) "5"
string(7) "0.33333"
bool(false)
string(1) "5"
bool(false)
string(1) "5"
array(3) {
  ["global_value"]=>
  string(1) "0"
  ["local_value"]=>
  string(1) "5"
  ["access"]=>
  int(7)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn number_object() {
    super::assert_php(
        r#"<?php
// BcMath\Number: virtual props, operators, methods, clone/serialize
$n = new BcMath\Number("12.50");
var_dump($n->value, $n->scale, (string) $n);
var_dump(isset($n->value), isset($n->scale), property_exists($n, "value"));
var_dump($n->add("0.25")->value, $n->sub(1)->value, $n->mul(2)->value);
var_dump($n->div("2")->value, $n->mod("5")->value, $n->pow(2)->value);
var_dump($n->sqrt()->value, $n->floor()->value, $n->ceil()->value);
var_dump($n->compare("12.5"), $n->compare("13"));
// operators
var_dump(($n + "0.5")->value, ($n - 0.5)->value, ($n * 2)->value);
var_dump(($n / 2)->value, ($n % 5)->value, ($n ** 2)->value);
var_dump("0.5" + $n);
// bool cast and truthiness
var_dump((bool) $n, (bool) new BcMath\Number("0"));
var_dump($n == new BcMath\Number("12.5"), $n < new BcMath\Number("13"));
// clone is independent
$c = clone $n;
var_dump($c->value, $c == $n);
// serialization round trip
$s = serialize($n);
echo $s, "\n";
var_dump(unserialize($s)->value);
// by-reference fetch of a virtual property (GH-18641)
$r = &$n->value;
var_dump($r);
"#,
        r#"string(5) "12.50"
int(2)
string(5) "12.50"
bool(true)
bool(true)
bool(true)
string(5) "12.75"
string(5) "11.50"
string(5) "25.00"
string(4) "6.25"
string(4) "2.50"
string(8) "156.2500"
string(14) "3.535533905932"
string(2) "12"
string(2) "13"
int(0)
int(-1)

Deprecated: Implicit conversion from float 0.5 to int loses precision in /case.php on line 11
string(5) "13.00"
string(5) "12.50"
string(5) "25.00"
string(4) "6.25"
string(4) "2.50"
string(8) "156.2500"
object(BcMath\Number)#2 (2) {
  ["value"]=>
  string(5) "13.00"
  ["scale"]=>
  int(2)
}
bool(true)
bool(false)
bool(true)
bool(true)
string(5) "12.50"
bool(true)
O:13:"BcMath\Number":1:{s:5:"value";s:5:"12.50";}
string(5) "12.50"
string(5) "12.50"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn rounding() {
    super::assert_php(
        r#"<?php
// bcfloor/bcceil/bcround (ext/bcmath)
foreach (["1.0000", "1.45", "-1.45", "-2.000", "0.000", "-0.0001", "2.1"] as $v) {
    echo $v, " floor=", bcfloor($v), " ceil=", bcceil($v), "\n";
}
$modes = [
    RoundingMode::HalfAwayFromZero, RoundingMode::HalfTowardsZero,
    RoundingMode::HalfEven, RoundingMode::HalfOdd,
    RoundingMode::TowardsZero, RoundingMode::AwayFromZero,
    RoundingMode::NegativeInfinity, RoundingMode::PositiveInfinity,
];
foreach (["0.5", "1.5", "2.5", "-0.5", "-1.5", "1.2345"] as $v) {
    foreach ($modes as $m) {
        echo bcround($v, 1, $m), " ";
    }
    echo "<- $v\n";
}
echo bcround("1.005", 2), "\n";
echo bcround("1.5"), "\n";
"#,
        r#"1.0000 floor=1 ceil=1
1.45 floor=1 ceil=2
-1.45 floor=-2 ceil=-1
-2.000 floor=-2 ceil=-2
0.000 floor=0 ceil=0
-0.0001 floor=-1 ceil=0
2.1 floor=2 ceil=3
0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.5 <- 0.5
1.5 1.5 1.5 1.5 1.5 1.5 1.5 1.5 <- 1.5
2.5 2.5 2.5 2.5 2.5 2.5 2.5 2.5 <- 2.5
-0.5 -0.5 -0.5 -0.5 -0.5 -0.5 -0.5 -0.5 <- -0.5
-1.5 -1.5 -1.5 -1.5 -1.5 -1.5 -1.5 -1.5 <- -1.5
1.2 1.2 1.2 1.2 1.2 1.3 1.2 1.3 <- 1.2345
1.01
2
"#
        .as_bytes(),
        0,
    );
}
