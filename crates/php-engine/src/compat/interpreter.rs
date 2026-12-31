#[test]
fn argument_paths() {
    super::assert_php(
        super::shared::INTERPRETER_ARGUMENT_PATHS,
        r#"int(28550)
int(501)
int(501)
int(8)
int(10)
int(17)
array(2) {
  [0]=>
  int(11)
  [1]=>
  int(17)
}
array(2) {
  [0]=>
  int(11)
  [1]=>
  int(12)
}
array(2) {
  [0]=>
  int(8)
  [1]=>
  int(10)
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(5)
}
int(8)
int(20)
int(32)
int(31)
int(2)
int(42)
int(41)
int(2)
int(77)
int(77)
Undefined array key 9
NULL
int(99)
61
00
ff
61
Uninitialized string offset 3

Uninitialized string offset -4

00
TypeError
Uninitialized string offset 4294967296

Uninitialized string offset -4294967299

Uninitialized string offset -9223372036854775808

Uninitialized string offset 9223372036854775807

array(1) {
  [0]=>
  int(1)
}
array(1) {
  [0]=>
  int(1)
}
array(3) {
  [0]=>
  int(6)
  [1]=>
  array(1) {
    [0]=>
    int(6)
  }
  [2]=>
  bool(true)
}
array(3) {
  [0]=>
  int(6)
  [1]=>
  array(1) {
    [0]=>
    int(6)
  }
  [2]=>
  bool(false)
}
array(3) {
  [0]=>
  int(9)
  [1]=>
  array(1) {
    [0]=>
    int(9)
  }
  [2]=>
  bool(true)
}
int(9)
array(1) {
  [0]=>
  int(9)
}
bool(true)
TypeError
int(11)
int(70)
int(71)
int(32650)
int(24)
int(15)
int(12)
string(1) "3"
TypeError
array(1) {
  [0]=>
  int(2)
}
array(1) {
  [0]=>
  int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_iteration_snapshots() {
    super::assert_php(
        super::shared::INTERPRETER_ARRAY_ITERATION_SNAPSHOTS,
        r#"int(10680)
float(10681.5)
int(560)
float(7.37869762948382E+20)
float(3320.5)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
int(2)
float(2.5)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_key_exists() {
    super::assert_php(
        super::shared::INTERPRETER_ARRAY_KEY_EXISTS,
        r#"bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
NULL
int(64)
8192:Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
8192:Implicit conversion from float 1.5 to int loses precision
bool(true)
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn assignment_values() {
    super::assert_php(
        super::shared::INTERPRETER_ASSIGNMENT_VALUES,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
array(4) {
  [0]=>
  int(504)
  [1]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
  [2]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(9)
  }
  [3]=>
  array(2) {
    [0]=>
    array(2) {
      [0]=>
      int(1)
      [1]=>
      int(2)
    }
    [1]=>
    array(3) {
      [0]=>
      int(3)
      [1]=>
      int(4)
      [2]=>
      int(5)
    }
  }
}
array(2) {
  [0]=>
  string(4) "v104"
  [1]=>
  int(4)
}
array(2) {
  [0]=>
  array(1) {
    [0]=>
    int(6)
  }
  [1]=>
  array(1) {
    [0]=>
    int(6)
  }
}
array(1) {
  [0]=>
  int(6)
}
drop count
drop replace
replaced
int(1)
array(2) {
  [0]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
  [1]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
}
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(3)
  [2]=>
  int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn assoc_array_ops() {
    super::assert_php(
        r#"<?php
function checked_assoc_nul_lookup(array $items) {
    return $items["value\0key"];
}

function checked_assoc_add(array $items, int $delta) {
    $items['counter'] += $delta;
    return $items['counter'];
}

function checked_assoc_flag(array $items) {
    return $items['flag'];
}

function checked_assoc_loop(array $items, int $rounds): int {
    hrtime(true);
    $snapshot = $items;
    for ($i = 0; $i < $rounds; ++$i) {
        $items['counter'] += 1;
    }
    return $items['counter'] - $snapshot['counter'];
}

$items = ["value\0key" => -0.0, 'counter' => 7, 'flag' => true];
$lookup = 'checked_assoc_nul_lookup';
$add = 'checked_assoc_add';
$flag = 'checked_assoc_flag';
for ($i = 0; $i < 24; ++$i) {
    $lookup($items);
    $add($items, 3);
    $flag($items);
}
var_dump(checked_assoc_nul_lookup($items));
var_dump(checked_assoc_add($items, 3), $items['counter']);
$linked = 13;
$reference = ['counter' => &$linked];
var_dump(checked_assoc_add($reference, 4), $linked);
var_dump(checked_assoc_add(['counter' => PHP_INT_MAX], 1));
set_error_handler(function ($kind, $message) {
    echo $message, "\n";
    return true;
});
var_dump(checked_assoc_flag(['other' => false]));
restore_error_handler();
var_dump(checked_assoc_loop($items, 100), $items['counter']);
"#,
        r#"float(-0)
int(10)
int(7)
int(17)
int(17)
float(9.223372036854776E+18)
Undefined array key "flag"
NULL
int(100)
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn branch_and_dimension_send() {
    super::assert_php(
        super::shared::INTERPRETER_BRANCH_AND_DIMENSION_SEND,
        r#"["probe","-"]
["probe","number"]
["letter","letter"]
["probe","null"]
["probe","-"]
["probe","probe"]
["-","-"]
["probe","probe"]
["probe","-"]
first 1
second 2
third 3
last 3
array(2) {
  [0]=>
  int(40)
  [1]=>
  int(40)
}
array(2) {
  [0]=>
  int(41)
  [1]=>
  int(41)
}
int(41)
array(2) {
  [0]=>
  string(5) "index"
  [1]=>
  string(5) "index"
}
array(2) {
  [0]=>
  string(4) "text"
  [1]=>
  string(4) "text"
}
Undefined array key "none" line 27
missing
get x
get x
count
count
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(1)
}
array(4) {
  [0]=>
  int(3)
  [1]=>
  int(4)
  [2]=>
  int(8)
  [3]=>
  int(8)
}
array(4) {
  [0]=>
  int(3)
  [1]=>
  int(4)
  [2]=>
  int(2)
  [3]=>
  int(2)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn branching_functions() {
    super::assert_php(
        r#"<?php
function cfg_sum($limit, $seed) {
    $sum = $seed;
    for ($i = 0; $i < $limit; ++$i) {
        $sum += $i;
        if (($i & 3) === 3) {
            $sum -= 2;
        }
        if ($i === 13) {
            return $sum;
        }
    }
    return $sum;
}

function cfg_widen(int $limit, int $seed): float {
    $sum = 0.5;
    for ($i = 0; $i < $limit; ++$i) {
        $sum += $i * 0.5;
        if ($sum > 10.0) {
            return $sum;
        }
    }
    return $seed;
}

function cfg_score(int $value, int $mode): int {
    if ($mode < 0) {
        return $value ^ 123;
    }
    if ($mode < 20) {
        return $value + 19;
    }
    return $value - 37;
}

$sum = 'cfg_sum';
$widen = 'cfg_widen';
$score = 'cfg_score';
var_dump($sum(5, 9), $sum(100, 0), $sum(5, PHP_INT_MAX - 1));
var_dump($widen(0, PHP_INT_MIN), $widen(12, 3));
for ($i = 0; $i < 320; ++$i) {
    $score($i, ($i & 63) - 15);
}
var_dump($score(100, -1), $score(100, 1), $score(100, 20));
"#,
        r#"int(17)
int(85)
float(9.223372036854776E+18)
float(-9.223372036854776E+18)
float(11)
int(31)
int(119)
int(63)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtin_arguments() {
    super::assert_php(
        super::shared::INTERPRETER_BUILTIN_ARGUMENTS,
        r#"array(8) {
  [0]=>
  string(11) "local:abcab"
  [1]=>
  string(5) "abcab"
  [2]=>
  bool(true)
  [3]=>
  int(3)
  [4]=>
  int(4)
  [5]=>
  int(0)
  [6]=>
  bool(false)
  [7]=>
  string(11) "hello-world"
}
array(8) {
  [0]=>
  string(11) "local:abcab"
  [1]=>
  string(5) "abcab"
  [2]=>
  bool(true)
  [3]=>
  int(3)
  [4]=>
  int(4)
  [5]=>
  int(0)
  [6]=>
  bool(false)
  [7]=>
  string(11) "hello-world"
}
int(32)
substr_compare(): Argument #3 ($offset) must be contained in argument #1 ($haystack)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtin_type_checks() {
    super::assert_php(
        r#"<?php

function math_kernel_int(int $n): int {
    $acc = 0;
    for ($i = -$n; $i <= $n; $i++) {
        $a = abs($i);
        $lo = min($a, 50);
        $hi = max($lo, 5);
        $q = intdiv($hi + 17, 3);
        if (is_int($q) && !is_float($q) && is_scalar($q)) {
            $acc += $q;
        }
    }
    return $acc;
}

function math_kernel_float(int $n): float {
    $acc = 0.0;
    for ($i = 1; $i <= $n; $i++) {
        $x = (float)$i * 0.125;
        $s = sqrt($x) + abs(-$x) + floor($x) + ceil($x);
        $c = min(max($s, 1.5), 25.0);
        $t = sin($x) + cos($x) + fmod($c, 3.5);
        if (is_float($t) && is_finite($t) && !is_nan($t) && !is_infinite($t)) {
            $acc += $t;
        }
    }
    return $acc;
}

function exp_log_kernel(int $n): float {
    $sum = 0.0;
    for ($i = 1; $i <= $n; $i++) {
        $sum += log(exp((float)$i * 0.01));
    }
    return $sum;
}

function string_kernel(string $s, string $ch, int $iters): int {
    $acc = 0;
    for ($i = 0; $i < $iters; $i++) {
        if (is_string($s) && !is_array($s) && !is_null($s)) {
            $acc += strlen($s) + ord($ch) + strlen("lit") + ord("Z");
        }
    }
    return $acc;
}

function ord_length_check(string $s): int {
    return ord($s);
}

function array_sizeof_kernel(array $a, int $iters): int {
    $acc = 0;
    for ($i = 0; $i < $iters; $i++) {
        if (is_array($a) && !is_int($a)) {
            $acc += sizeof($a) + count($a);
        }
    }
    return $acc;
}

function safe_abs_call(int $x): int|float {
    return abs($x);
}

function safe_intdiv_call(int $a, int $b): int {
    return intdiv($a, $b);
}

function safe_min_f(float $a, float $b): float {
    return min($a, $b);
}

function rec_clamp(int $n): int {
    if ($n <= 1) {
        return 1;
    }
    return min(max(rec_clamp($n - 1) + abs($n - 5), 1), 100000);
}

// Check repeated calls and loops
echo "int_kernel=" . math_kernel_int(200) . "\n";
echo "float_kernel=" . sprintf("%.9f", math_kernel_float(200)) . "\n";
echo "exp_log=" . sprintf("%.9f", exp_log_kernel(200)) . "\n";
echo "str_kernel=" . string_kernel("HelloWorld", "H", 200) . "\n";
echo "empty_str=" . string_kernel("", "A", 200) . "\n";
$ord_sum = 0;
for ($i = 0; $i < 25; $i++) {
    $ord_sum += ord_length_check("X");
}
echo "ord_sum=$ord_sum\n";
echo "ord_empty=" . ord_length_check("") . "\n";
echo "ord_multi=" . ord_length_check("AB") . "\n";
echo "arr_sizeof=" . array_sizeof_kernel([1, 2, 3, 4, 5], 200) . "\n";
echo "rec_clamp=" . rec_clamp(25) . "\n";

$abs_sum = 0;
for ($i = 0; $i < 30; $i++) {
    $abs_sum += safe_abs_call(-$i);
}
echo "abs_sum=$abs_sum\n";
// abs(PHP_INT_MIN) must promote to float
var_dump(safe_abs_call(PHP_INT_MIN));

$div_sum = 0;
for ($i = 1; $i <= 30; $i++) {
    $div_sum += safe_intdiv_call($i * 10, 3);
}
echo "div_sum=$div_sum\n";
// DivisionByZeroError
try {
    safe_intdiv_call(10, 0);
} catch (DivisionByZeroError $e) {
    echo "div0=" . $e->getMessage() . "\n";
}
// ArithmeticError on PHP_INT_MIN / -1
try {
    safe_intdiv_call(PHP_INT_MIN, -1);
} catch (ArithmeticError $e) {
    echo "min_neg1=" . $e->getMessage() . "\n";
}

// Warm safe_min_f then verify float values and IEEE-754 predicates
$mf = 0.0;
for ($i = 0; $i < 30; $i++) {
    $mf += safe_min_f((float)$i, 10.5);
}
echo "min_f_sum=" . sprintf("%.1f", $mf) . "\n";
var_dump(is_nan(NAN), is_nan(1.5), is_infinite(INF), is_finite(INF), is_finite(42));
"#,
        r#"int_kernel=7997
float_kernel=167.226635919
exp_log=201.000000000
str_kernel=35000
empty_str=31600
ord_sum=2200

Deprecated: ord(): Providing an empty string is deprecated in /case.php on line 50
ord_empty=0

Deprecated: ord(): Providing a string that is not one byte long is deprecated. Use ord($str[0]) instead in /case.php on line 50
ord_multi=65
arr_sizeof=2000
rec_clamp=217
abs_sum=435
float(9.223372036854776E+18)
div_sum=1540
div0=Division by zero
min_neg1=Division of PHP_INT_MIN by -1 is not an integer
min_f_sum=254.5
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn cross_function_calls() {
    super::assert_php(
        super::shared::INTERPRETER_CROSS_FUNCTION_CALLS,
        b"helpers=55987250\nlerp=5960\nfloat(9.223372036854776E+18)\ndiv_err=Division by zero fn=safe_div\n",
        0,
    );
}

#[test]
fn declared_properties() {
    super::assert_php(
        r#"<?php
class CheckedPropertyCounter {
    public int $value = 1;

    public function add(int $delta): int {
        $this->value += $delta;
        return $this->value;
    }

    public function read(): int {
        return $this->value;
    }

    public function postIncrement(): int {
        return $this->value++;
    }

    public function preDecrement(): int {
        return --$this->value;
    }
}

function checked_counter_store(CheckedPropertyCounter $counter, int $value): int {
    $counter->value = $value;
    return $counter->value;
}

function checked_counter_read(CheckedPropertyCounter $counter): int {
    return $counter->value;
}

function checked_counter_loop(CheckedPropertyCounter $counter, int $steps): int {
    hrtime(true);
    for ($i = 0; $i < $steps; ++$i) {
        $counter->value += 1;
    }
    return $counter->value;
}

$counter = new CheckedPropertyCounter;
$store = 'checked_counter_store';
$read = 'checked_counter_read';
$addMethod = 'add';
$readMethod = 'read';
$post = 'postIncrement';
$pre = 'preDecrement';
for ($i = 0; $i < 24; ++$i) {
    $store($counter, 4);
    $counter->$addMethod(1);
    $read($counter);
    $counter->$readMethod();
    $counter->$post();
    $counter->$pre();
}
var_dump(checked_counter_store($counter, 10));
var_dump($counter->add(2), $counter->read(), checked_counter_read($counter));
var_dump($counter->postIncrement(), $counter->preDecrement());
var_dump(checked_counter_loop($counter, 100));
$alias =& $counter->value;
var_dump($counter->add(3), $alias);
unset($alias);
$overflow = new CheckedPropertyCounter;
$overflow->value = PHP_INT_MAX;
try {
    $overflow->add(1);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($overflow->value, $counter->value);
"#,
        r#"int(10)
int(12)
int(12)
int(12)
int(12)
int(12)
int(112)
int(115)
int(115)
Cannot assign float to property CheckedPropertyCounter::$value of type int
int(9223372036854775807)
int(115)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn double_incdec() {
    super::assert_php(
        r#"<?php
declare(strict_types=1);

$value = 1.5;
var_dump(++$value);
var_dump($value++);
var_dump($value);
var_dump(--$value);
var_dump($value--);
var_dump($value);

// References must keep the generic reference-following path.
$alias = &$value;
++$alias;
var_dump($value);

// Non-finite values use the same IEEE arithmetic as the generic path.
$infinity = INF;
var_dump(++$infinity);
$nan = NAN;
var_dump(--$nan);
"#,
        b"float(2.5)\nfloat(2.5)\nfloat(3.5)\nfloat(2.5)\nfloat(2.5)\nfloat(1.5)\nfloat(2.5)\nfloat(INF)\nfloat(NAN)\n",
        0,
    );
}

#[test]
fn dynamic_leaf_calls() {
    super::assert_php(
        super::shared::INTERPRETER_DYNAMIC_LEAF_CALLS,
        r#"int(180900)
int(539100)
int(7)
int(8)
float(3)
TypeError leafAdd
int(9)
int(7)
int(8)
float(3)
TypeError leafAdd
int(9)
int(15)
int(18)
int(3)
TypeError leafMul
int(21)
array(3) {
  [0]=>
  int(1)
  [1]=>
  array(1) {
    [0]=>
    int(5)
  }
  [2]=>
  string(11) "leafObserve"
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  array(1) {
    [0]=>
    string(1) "6"
  }
  [2]=>
  string(11) "leafObserve"
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  array(1) {
    [0]=>
    float(1)
  }
  [2]=>
  string(11) "leafObserve"
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  array(1) {
    [0]=>
    array(0) {
    }
  }
  [2]=>
  string(11) "leafObserve"
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  array(1) {
    [0]=>
    int(7)
  }
  [2]=>
  string(11) "leafObserve"
}
bool(true)
return type checked
array(2) {
  [0]=>
  int(301)
  [1]=>
  int(299)
}
array(2) {
  [0]=>
  int(17)
  [1]=>
  int(17)
}
array(2) {
  [0]=>
  int(12)
  [1]=>
  int(10)
}
int(300)
int(6)
array(1) {
  [0]=>
  string(5) "first"
}
ArgumentCountError leafAdd
int(9)
A non-numeric value encountered leafAdd
int(11)
int(11)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn float_functions() {
    super::assert_php(
        r#"<?php
function checked_float_arithmetic($a, $b) {
    if ($a < $b) {
        $result = ($a + $b) * $b;
    } else {
        $result = $a - $b;
    }
    return $result / $b;
}

function checked_float_product($a, $b) {
    return $a * $b;
}

function checked_float_order($a, $b) {
    return $a <= $b;
}

foreach (['checked_float_arithmetic', 'checked_float_product', 'checked_float_order'] as $warm) {
    for ($i = 0; $i < 24; $i++) {
        $warm(1.0, 2.0);
    }
}

var_dump(checked_float_arithmetic(1.0, 2.0), checked_float_arithmetic(4.0, 2.0));
var_dump(checked_float_product(-0.0, 2.0), checked_float_product(INF, 0.0));
var_dump(checked_float_order(NAN, 1.0), checked_float_order(-0.0, 0.0));
try {
    checked_float_arithmetic(4.0, -0.0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
"#,
        b"float(3)\nfloat(1)\nfloat(-0)\nfloat(NAN)\nbool(false)\nbool(true)\nDivision by zero\n",
        0,
    );
}

#[test]
fn float_loops() {
    super::assert_php(
        r#"<?php
function float_blend(float $left, int $offset, float $right): float {
    $left -= (float) $offset;
    if ($left <= $right) {
        return ($left + $right) * $right;
    }
    return $left / $right;
}

function float_product(float $left, float $right): float {
    return $left * $right;
}

function float_order(float $left, float $right): int {
    return $left <=> $right;
}

$blend = 'float_blend';
$product = 'float_product';
$order = 'float_order';
for ($i = 0; $i < 320; ++$i) {
    $blend(4.0, 2, 3.0);
    $product(2.0, 3.0);
    $order(2.0, 3.0);
}

var_dump($blend(4.0, 2, 3.0), $blend(8.0, 2, 3.0));
var_dump($blend(0.0, PHP_INT_MIN, 2.0));
var_dump($product(-0.0, 2.0), is_nan($product(INF, 0.0)));
$nan = unpack('E', hex2bin('fff800000000002a'))[1];
echo bin2hex(pack('E', $product($nan, 2.0))), "\n";
var_dump($order($nan, 1.0), $order(1.0, $nan), $order(-0.0, 0.0));
foreach ([0.0, -0.0] as $zero) {
    try {
        $blend(8.0, 2, $zero);
    } catch (DivisionByZeroError $error) {
        echo $error->getMessage(), "\n";
    }
}

$sum = 0.0;
try {
    for ($i = 0; $i < 150; ++$i) {
        $sum += 0.5;
        $quotient = $sum / (129 - $i);
    }
} catch (DivisionByZeroError $error) {
    var_dump($i, $sum, $quotient);
    echo $error->getMessage(), "\n";
}
"#,
        r#"float(15)
float(2)
float(4.611686018427388E+18)
float(-0)
bool(true)
fff800000000002a
int(1)
int(1)
int(0)
Division by zero
Division by zero
int(129)
float(65)
float(64.5)
Division by zero
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach_cursor() {
    super::assert_php(
        r#"<?php
function checked_foreach_sum(array $items) {
    hrtime(true);
    $sum = 0;
    foreach ($items as $index => $value) {
        $sum += $value + $index;
    }
    return $sum;
}

var_dump(checked_foreach_sum(range(1, 120)));
$mixed = array_fill(0, 120, 2);
$mixed[75] = 3.5;
var_dump(checked_foreach_sum($mixed));
$linked = 7;
$references = array_fill(0, 120, 2);
$references[75] =& $linked;
var_dump(checked_foreach_sum($references), $linked);
"#,
        b"int(14400)\nfloat(7381.5)\nint(7385)\nint(7)\n",
        0,
    );
}

#[test]
fn frame_lifetimes() {
    super::assert_php(
        super::shared::INTERPRETER_FRAME_LIFETIMES,
        r#"int(12)
float(9.223372036854776E+18)
float(9.223372036854776E+18)
int(15)
Modulo by zero|owned_mod|13,0
int(8)
TypeError|owned_recursive|double
float(9.223372036854776E+18)
int(2)
int(1)
int(9223372036854775807)
float(3241.5)
int(10)
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn function_literals() {
    super::assert_php(
        super::shared::INTERPRETER_FUNCTION_LITERALS,
        r#"2144
A-L|B-R:T;A-L|B-R:T;A-L|B-R:T;
64
string(8) "abcdefgh" interned
string(8) "ijklmnop" interned
qrstuvwx!
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn function_method_calls() {
    super::assert_php(
        super::shared::INTERPRETER_FUNCTION_METHOD_CALLS,
        r#"int(4152)
int(96)
int(106)
int(210)
CheckedMethodTarget::update(): Return value must be of type int, float returned
CheckedMethodTarget::update(): Return value must be of type int, float returned
int(98)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fused_loop_edges() {
    super::assert_php(
        r#"<?php
class LoopMarker {}
function countEdges($limit, $marker) {
    $a = $b = $c = $d = $e = $f = $g = 0;
    do { ++$a; } while ($a < $limit);
    do { ++$b; } while ($b <= $limit);
    do { ++$c; } while ($c !== $limit);
    do { ++$d; } while ($d != $limit);
    do { $v = ++$e < $limit ? $e : null; } while (isset($v));
    do { $v = ++$f < $limit ? $f : null; } while (is_int($v));
    do { $v = ++$g < $limit ? $marker : null; } while ($v instanceof LoopMarker);
    return [$a, $b, $c, $d, $e, $f, $g];
}
$marker = new LoopMarker;
for ($i = 0; $i < 40; ++$i) {
    countEdges(3, $marker);
}
foreach ([1, 1023, 1024, 1025, 4097] as $limit) {
    echo implode(',', countEdges($limit, $marker)), "\n";
}
"#,
        r#"1,2,1,1,1,1,1
1023,1024,1023,1023,1023,1023,1023
1024,1025,1024,1024,1024,1024,1024
1025,1026,1025,1025,1025,1025,1025
4097,4098,4097,4097,4097,4097,4097
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn helper_arguments() {
    super::assert_php(
        r#"<?php
function checked_add_arguments(int $first, int $second): int {
    return $first + $second;
}

function checked_prepare_arguments(int $base, int $factor): int {
    return checked_add_arguments($base, $factor * 2);
}

$call = 'checked_prepare_arguments';
for ($i = 0; $i < 24; ++$i) {
    $call(10, $i);
}
var_dump($call(10, 9));
try {
    $call(10, PHP_INT_MAX);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($call(10, 3));
"#,
        r#"int(28)
checked_add_arguments(): Argument #2 ($second) must be of type int, float given, called in /case.php on line 7
int(16)
"#.as_bytes(),
        0,
    );
}

#[test]
fn inferred_method_returns() {
    super::assert_php(
        super::shared::INTERPRETER_INFERRED_METHOD_RETURNS,
        b"int(960)\nint(1320)\nint(1800)\nint(1560)\n",
        0,
    );
}

#[test]
fn integer_bitwise() {
    super::assert_php(
        r#"<?php
function owned_bitwise($a, $b) {
    $mask = $a & $b;
    $blend = $a | $b;
    $blend ^= $mask;
    return $blend;
}

for ($i = 0; $i < 128; $i++) {
    $value = owned_bitwise($i, -17);
}
var_dump($value, owned_bitwise(PHP_INT_MAX, -1), owned_bitwise(PHP_INT_MIN, 1));
"#,
        b"int(-112)\nint(-9223372036854775808)\nint(-9223372036854775807)\n",
        0,
    );
}

#[test]
fn integer_branch_loop() {
    super::assert_php(
        r#"<?php
function branch_loop($limit, $sum) {
    for ($i = 0; $i < $limit; $i++) {
        if (($i & 1) == 0) {
            $sum += $i;
        } else {
            $sum -= $i;
        }
    }
    return $sum;
}

var_dump(branch_loop(0, 9), branch_loop(10, 0));
var_dump(branch_loop(5, PHP_INT_MAX - 1));
"#,
        b"int(9)\nint(-5)\nfloat(9.223372036854776E+18)\n",
        0,
    );
}

#[test]
fn integer_call_chain() {
    super::assert_php(
        super::shared::INTERPRETER_INTEGER_CALL_CHAIN,
        r#"array(3) {
  [0]=>
  int(-6)
  [1]=>
  bool(true)
  [2]=>
  int(1)
}
array(3) {
  [0]=>
  float(-9.223372036854776E+18)
  [1]=>
  bool(true)
  [2]=>
  int(-9223372036854775807)
}
array(3) {
  [0]=>
  float(9.223372036854776E+18)
  [1]=>
  bool(false)
  [2]=>
  float(9.223372036854776E+18)
}
array(3) {
  [0]=>
  float(9.223372036854776E+18)
  [1]=>
  bool(false)
  [2]=>
  float(9.223372036854776E+18)
}
array(3) {
  [0]=>
  float(1.8446744073709552E+19)
  [1]=>
  bool(false)
  [2]=>
  float(1.8446744073709552E+19)
}
array(3) {
  [0]=>
  int(-9223372030926249008)
  [1]=>
  bool(true)
  [2]=>
  int(-9223372030926249000)
}
array(3) {
  [0]=>
  float(9.22337203700025E+18)
  [1]=>
  bool(false)
  [2]=>
  float(9.22337203700025E+18)
}
array(3) {
  [0]=>
  float(1.8446744073709552E+19)
  [1]=>
  bool(true)
  [2]=>
  int(154)
}
array(3) {
  [0]=>
  float(61.25)
  [1]=>
  bool(true)
  [2]=>
  float(-2.75)
}
array(3) {
  [0]=>
  int(49)
  [1]=>
  bool(false)
  [2]=>
  int(37)
}
Unsupported operand types: array * int
int(22)
int(33)
array(3) {
  [0]=>
  int(19)
  [1]=>
  bool(true)
  [2]=>
  int(7)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn integer_cv_loop() {
    super::assert_php(
        r#"<?php
function observed_loop($sum, $n) {
    for ($i = 0; $i < $n; $i++) {
        $sum += $i;
    }
    var_dump($sum, $i);
}

observed_loop(0, 10000);
observed_loop(PHP_INT_MAX - 10000000, 10000);
"#,
        b"int(49995000)\nint(10000)\nfloat(9.223372036894812E+18)\nint(10000)\n",
        0,
    );
}

#[test]
fn integer_forward_blocks() {
    super::assert_php(
        r#"<?php
function forward_math($a, $b) {
    if ($a < $b) {
        $a += $b;
    } else {
        $a -= $b;
    }
    if ($a < 0) {
        return $a * 2;
    }
    return $a + 3;
}

$warm = 'forward_math';
for ($i = 0; $i < 24; $i++) {
    $warm(2, 5);
}

var_dump(forward_math(2, 5), forward_math(-8, 1), forward_math(5, 2));
var_dump(forward_math(PHP_INT_MAX - 1, 0), forward_math(PHP_INT_MAX - 1, PHP_INT_MAX));
"#,
        b"int(10)\nint(-14)\nint(6)\nfloat(9.223372036854776E+18)\nfloat(1.8446744073709552E+19)\n",
        0,
    );
}

#[test]
fn integer_function_counter() {
    super::assert_php(
        r#"<?php
function whole_counter($start, $limit) {
    for ($index = $start; $index < $limit; $index += 2) {
    }
    return $index;
}

var_dump(whole_counter(1, 0), whole_counter(0, 1), whole_counter(0, 10000));
var_dump(whole_counter(PHP_INT_MAX - 3, PHP_INT_MAX));
"#,
        b"int(1)\nint(2)\nint(10000)\nfloat(9.223372036854776E+18)\n",
        0,
    );
}

#[test]
fn integer_loop_state() {
    super::assert_php(
        r#"<?php
function observed_loop($sum, $n) {
    $i = 0;
    while ($i < $n) {
        $sum = $sum + $i;
        $i = $i + 1;
    }
    var_dump($sum, $i);
}

observed_loop(0, 10000);
observed_loop(PHP_INT_MAX - 10000000, 10000);
"#,
        b"int(49995000)\nint(10000)\nfloat(9.223372036894812E+18)\nint(10000)\n",
        0,
    );
}

#[test]
fn integer_operators() {
    super::assert_php(
        r#"<?php
function checked_shift_left(int $left, int $right): int {
    return $left << $right;
}

function checked_shift_right(int $left, int $right): int {
    return $left >> $right;
}

function checked_remainder(int $left, int $right): int {
    return $left % $right;
}

function checked_mixed_identical(int $left, float $right): bool {
    return $left === $right;
}

function checked_float_identical(float $left, float $right): bool {
    return $left === $right;
}

function checked_mixed_order(int $left, float $right): int {
    return $left <=> $right;
}

function checked_integer_order(int $left, int $right): int {
    return $left <=> $right;
}

$shiftLeft = 'checked_shift_left';
$shiftRight = 'checked_shift_right';
$remainder = 'checked_remainder';
$mixedEqual = 'checked_mixed_identical';
$floatEqual = 'checked_float_identical';
$mixedOrder = 'checked_mixed_order';
$intOrder = 'checked_integer_order';
for ($i = 0; $i < 320; ++$i) {
    $shiftLeft(-2, 1);
    $shiftRight(-2, 1);
    $remainder(9, 2);
    $mixedEqual(1, 1.0);
    $floatEqual(1.0, 1.0);
    $mixedOrder(1, 1.0);
    $intOrder(-1, 1);
}
var_dump($shiftLeft(1, 63), $shiftLeft(-3, 64), $shiftLeft(2, PHP_INT_MAX));
var_dump($shiftRight(-2, 64), $shiftRight(33, PHP_INT_MAX));
var_dump($remainder(PHP_INT_MIN, -1), $remainder(-17, 3), $remainder(17, -3));
var_dump($intOrder(PHP_INT_MIN, PHP_INT_MAX), $intOrder(1, -1), $intOrder(7, 7));
var_dump(checked_mixed_identical(1, 1.0));
var_dump(checked_float_identical(-0.0, 0.0), checked_float_identical(NAN, NAN));
var_dump(checked_mixed_order(PHP_INT_MAX, 9.223372036854776E+18), checked_mixed_order(2, NAN));
foreach ([$shiftLeft, $shiftRight] as $shift) {
    try {
        $shift(1, -1);
    } catch (ArithmeticError $error) {
        echo $error->getMessage(), "\n";
    }
}
try {
    $remainder(10, 0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
"#,
        r#"int(-9223372036854775808)
int(0)
int(0)
int(-1)
int(0)
int(0)
int(-2)
int(2)
int(-1)
int(1)
int(0)
bool(false)
bool(true)
bool(false)
int(0)
int(1)
Bit shift by negative number
Bit shift by negative number
Modulo by zero
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn integer_overflow() {
    super::assert_php(
        r#"<?php
declare(strict_types=1);

// 1. Signed int overflow inside loop (Add / AssignOp +=)
$v = PHP_INT_MAX - 100;
for ($i = 0; $i < 150; $i++) {
    $v += 1;
}
var_dump($v);

// 2. Signed int overflow inside leaf function (PostInc)
function inc_past_max(int $start, int $steps) {
    $x = $start;
    for ($i = 0; $i < $steps; $i++) {
        $x++;
    }
    return $x;
}
var_dump(inc_past_max(PHP_INT_MAX - 50, 100));

// 3. Signed int overflow in Mul inside leaf function
function mul_loop(int $n) {
    $x = 1;
    for ($i = 0; $i < $n; $i++) {
        $x *= 10;
    }
    return $x;
}
var_dump(mul_loop(20));

// 4. Signed int underflow in Sub inside leaf function
function sub_past_min(int $start, int $steps) {
    $x = $start;
    for ($i = 0; $i < $steps; $i++) {
        $x -= 1;
    }
    return $x;
}
var_dump(sub_past_min(PHP_INT_MIN + 50, 100));

// 5. Overflow in recursive function
function rec_double(int $n, int $v) {
    if ($n <= 0) {
        return $v;
    }
    return rec_double($n - 1, $v + $v);
}
for ($k = 0; $k < 20; $k++) {
    $r = rec_double(5, 1);
}
var_dump(rec_double(65, 1));
"#,
        r#"float(9.223372036854776E+18)
float(9.223372036854776E+18)
float(1.0E+20)
float(-9.223372036854776E+18)

Fatal error: Uncaught TypeError: rec_double(): Argument #2 ($v) must be of type int, float given, called in /case.php on line 46 and defined in /case.php:42
Stack trace:
#0 /case.php(46): rec_double(2, 9.2233720368548E+18)
#1 /case.php(46): rec_double(3, 4611686018427387904)
#2 /case.php(46): rec_double(4, 2305843009213693952)
#3 /case.php(46): rec_double(5, 1152921504606846976)
#4 /case.php(46): rec_double(6, 576460752303423488)
#5 /case.php(46): rec_double(7, 288230376151711744)
#6 /case.php(46): rec_double(8, 144115188075855872)
#7 /case.php(46): rec_double(9, 72057594037927936)
#8 /case.php(46): rec_double(10, 36028797018963968)
#9 /case.php(46): rec_double(11, 18014398509481984)
#10 /case.php(46): rec_double(12, 9007199254740992)
#11 /case.php(46): rec_double(13, 4503599627370496)
#12 /case.php(46): rec_double(14, 2251799813685248)
#13 /case.php(46): rec_double(15, 1125899906842624)
#14 /case.php(46): rec_double(16, 562949953421312)
#15 /case.php(46): rec_double(17, 281474976710656)
#16 /case.php(46): rec_double(18, 140737488355328)
#17 /case.php(46): rec_double(19, 70368744177664)
#18 /case.php(46): rec_double(20, 35184372088832)
#19 /case.php(46): rec_double(21, 17592186044416)
#20 /case.php(46): rec_double(22, 8796093022208)
#21 /case.php(46): rec_double(23, 4398046511104)
#22 /case.php(46): rec_double(24, 2199023255552)
#23 /case.php(46): rec_double(25, 1099511627776)
#24 /case.php(46): rec_double(26, 549755813888)
#25 /case.php(46): rec_double(27, 274877906944)
#26 /case.php(46): rec_double(28, 137438953472)
#27 /case.php(46): rec_double(29, 68719476736)
#28 /case.php(46): rec_double(30, 34359738368)
#29 /case.php(46): rec_double(31, 17179869184)
#30 /case.php(46): rec_double(32, 8589934592)
#31 /case.php(46): rec_double(33, 4294967296)
#32 /case.php(46): rec_double(34, 2147483648)
#33 /case.php(46): rec_double(35, 1073741824)
#34 /case.php(46): rec_double(36, 536870912)
#35 /case.php(46): rec_double(37, 268435456)
#36 /case.php(46): rec_double(38, 134217728)
#37 /case.php(46): rec_double(39, 67108864)
#38 /case.php(46): rec_double(40, 33554432)
#39 /case.php(46): rec_double(41, 16777216)
#40 /case.php(46): rec_double(42, 8388608)
#41 /case.php(46): rec_double(43, 4194304)
#42 /case.php(46): rec_double(44, 2097152)
#43 /case.php(46): rec_double(45, 1048576)
#44 /case.php(46): rec_double(46, 524288)
#45 /case.php(46): rec_double(47, 262144)
#46 /case.php(46): rec_double(48, 131072)
#47 /case.php(46): rec_double(49, 65536)
#48 /case.php(46): rec_double(50, 32768)
#49 /case.php(46): rec_double(51, 16384)
#50 /case.php(46): rec_double(52, 8192)
#51 /case.php(46): rec_double(53, 4096)
#52 /case.php(46): rec_double(54, 2048)
#53 /case.php(46): rec_double(55, 1024)
#54 /case.php(46): rec_double(56, 512)
#55 /case.php(46): rec_double(57, 256)
#56 /case.php(46): rec_double(58, 128)
#57 /case.php(46): rec_double(59, 64)
#58 /case.php(46): rec_double(60, 32)
#59 /case.php(46): rec_double(61, 16)
#60 /case.php(46): rec_double(62, 8)
#61 /case.php(46): rec_double(63, 4)
#62 /case.php(46): rec_double(64, 2)
#63 /case.php(51): rec_double(65, 1)
#64 {main}
  thrown in /case.php on line 42
"#.as_bytes(),
        255,
    );
}

#[test]
fn isset_and_strings() {
    super::assert_php(
        r#"<?php
namespace Track3C {
    class Scanner {
        public string $html;
        public int $at = 0;
        public array $items;
        public mixed $vNull = null;
        public bool $vFalse = false;
        public bool $vTrue = true;
        public int $vZero = 0;
        public int $vOne = 1;
        public float $vFZero = 0.0;
        public float $vNan = NAN;
        public string $vEmpty = "";
        public string $vStrZero = "0";
        public string $vStr = "hi";
        public array $vArrEmpty = [];
        public array $vArr = [1];

        public function __construct(string $html, array $items) {
            $this->html = $html;
            $this->items = $items;
        }

        public function scanTags(): int {
            $n = strlen($this->html);
            $count = 0;
            $this->at = 0;
            while ($this->at < $n) {
                $p = strpos($this->html, '<', $this->at);
                if ($p === false) {
                    break;
                }
                $this->at = $p + 1;
                $ws = strspn($this->html, " \t\r\n", $this->at);
                $this->at += $ws;
                $tokLen = strcspn($this->html, " \t\r\n/>", $this->at);
                $tok = substr($this->html, $this->at, $tokLen);
                $ch = substr($this->html, $this->at, 1);
                if (isset($tok[0]) && !empty($tok[0])) {
                    $count += strlen($tok) + ord($ch);
                }
                $this->at += $tokLen + 1;
            }
            return $count;
        }

        public function checkIssetEmpty(): int {
            $bits = 0;
            for ($i = 0; $i < 80; $i++) {
                $b = 0;
                $b |= (int)isset($this->vNull) << 0;
                $b |= (int)empty($this->vNull) << 1;
                $b |= (int)isset($this->vFalse) << 2;
                $b |= (int)empty($this->vFalse) << 3;
                $b |= (int)isset($this->vTrue) << 4;
                $b |= (int)empty($this->vTrue) << 5;
                $b |= (int)empty($this->vZero) << 6;
                $b |= (int)empty($this->vOne) << 7;
                $b |= (int)empty($this->vFZero) << 8;
                $b |= (int)empty($this->vNan) << 9;
                $b |= (int)empty($this->vEmpty) << 10;
                $b |= (int)empty($this->vStrZero) << 11;
                $b |= (int)empty($this->vStr) << 12;
                $b |= (int)empty($this->vArrEmpty) << 13;
                $b |= (int)empty($this->vArr) << 14;
                $b |= (int)isset($this->items[0]) << 15;
                $b |= (int)empty($this->items[1]) << 16;
                $b |= (int)isset($this->items[2]) << 17;
                $b |= (int)empty($this->items[3]) << 18;
                $b |= (int)isset($this->items[99]) << 19;
                $b |= (int)empty($this->items[99]) << 20;
                $b |= (int)isset($this->items[-1]) << 21;
                $b |= (int)empty($this->items[-1]) << 22;
                $b |= (int)isset($this->vStrZero[0]) << 23;
                $b |= (int)empty($this->vStrZero[0]) << 24;
                $b |= (int)isset($this->vStrZero[5]) << 25;
                $b |= (int)empty($this->vStrZero[5]) << 26;
                $bits = $b;
            }
            return $bits;
        }
    }

    class MagicIsset {
        public string $x = "ok";
        public int $calls = 0;
        public function __isset(string $name): bool {
            $this->calls++;
            return $name === "x";
        }
        public function run(): int {
            $hits = 0;
            for ($i = 0; $i < 80; $i++) {
                if ($i === 50) {
                    unset($this->x);
                }
                if (isset($this->x)) {
                    $hits++;
                }
            }
            return $hits * 1000 + $this->calls;
        }
    }

    function strEdges(string $s): array {
        $out = [];
        for ($i = 0; $i < 60; $i++) {
            $p1 = strpos($s, "bc");
            $p2 = strpos($s, "", 2);
            $p3 = strpos($s, "z", 0);
            $sp1 = strspn($s, "ab", 0, 3);
            $sp2 = strspn($s, "ef", -2);
            $csp = strcspn($s, "de", 1, -1);
            $sub1 = substr($s, 1, 2);
            $sub2 = substr($s, 0, 1);
            $sub3 = substr($s, 10, 2);
            $sub4 = substr($s, -2);
            if ($i === 59) {
                $out = [$p1, $p2, $p3, $sp1, $sp2, $csp, $sub1, $sub2, $sub3, $sub4];
            }
        }
        return $out;
    }

    function strposOob(string $s): string {
        for ($i = 0; $i < 60; $i++) {
            $off = ($i === 55) ? 99 : 0;
            try {
                strpos($s, "a", $off);
            } catch (\ValueError $e) {
                return "ValueError@" . $i;
            }
        }
        return "none";
    }
}

namespace Track3COverride {
    function strlen(string $s): int {
        return 9000 + \strlen($s);
    }
    function substr(string $s, int $a, int $b = 1): string {
        return "NS:" . \substr($s, $a, $b);
    }
    function runOverride(): string {
        $sum = 0;
        $last = "";
        for ($i = 0; $i < 80; $i++) {
            $sum += strlen("abc");
            $last = substr("hello", 1, 2);
        }
        return $sum . ":" . $last;
    }
}

namespace {
    debug_zval_dump(substr("abc", 0, 1));
    debug_zval_dump(substr("abc", 0, 0));

    $items = ["x", "0", null, "", 42];
    unset($items[2]); // tombstone in packed array
    $sc = new \Track3C\Scanner(str_repeat("<div class='a'><span>hi</span></div>", 10), $items);
    echo "scan=" . $sc->scanTags() . "\n";
    echo "bits=" . $sc->checkIssetEmpty() . "\n";
    echo "magic=" . (new \Track3C\MagicIsset())->run() . "\n";
    echo "edges=" . json_encode(\Track3C\strEdges("abcdef")) . "\n";
    echo "oob=" . \Track3C\strposOob("abc") . "\n";
    echo "override=" . \Track3COverride\runOverride() . "\n";
}
"#,
        r#"string(1) "a" interned
string(0) "" interned
scan=2220

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61

Warning: unexpected NAN value was coerced to bool in /case.php on line 61
bits=97889630
magic=80030
edges=[1,2,false,2,2,2,"bc","a","","ef"]
oob=ValueError@55
override=720240:NS:el
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn method_overflow() {
    super::assert_php(
        r#"<?php

class Point {
    public int|float $x;
    public int|float $y;
    private int $steps = 0;

    public function __construct(int $x, int $y) {
        $this->x = $x;
        $this->y = $y;
    }

    public function move(int $dx, int $dy): int {
        $this->x += $dx;
        $this->y += $dy;
        $this->steps++;
        return $this->steps;
    }

    public function normSq(): int {
        return $this->x * $this->x + $this->y * $this->y;
    }

    public function distSq(self $other): int {
        $dx = $this->x - $other->x;
        $dy = $this->y - $other->y;
        return $dx * $dx + $dy * $dy;
    }

    public function accumulateLoop(int $n): int {
        $tag = strtoupper("ok");
        $sum = 0;
        for ($i = 1; $i <= $n; $i++) {
            $this->steps += 1;
            $sum += $this->x + $i;
        }
        return $tag === "OK" ? $sum : -1;
    }

    public function getSteps(): int {
        return $this->steps;
    }
}

class Point3D extends Point {
    public int $z;
    public function __construct(int $x, int $y, int $z) {
        parent::__construct($x, $y);
        $this->z = $z;
    }
}

function dot(Point $a, Point $b): int {
    return $a->x * $b->x + $a->y * $b->y;
}

class HookedBox {
    public int $reads = 0;
    public int $v = 10 {
        get {
            $this->reads++;
            return $this->v * 2;
        }
        set (int $val) {
            $this->v = $val + 1;
        }
    }

    public function bump(int $d): int {
        $this->v = $this->v + $d;
        return $this->v;
    }
}

$p1 = new Point(1, 2);
$p2 = new Point(4, 6);
$log = [];
for ($i = 0; $i < 40; $i++) {
    $s = $p1->move(1, 2);
    $d = $p1->distSq($p2);
    $dp = dot($p1, $p2);
    if ($i === 0 || $i === 25 || $i === 39) {
        $log[] = "$i:$s:$d:$dp";
    }
}
echo "move_dist_dot=", implode(",", $log), "\n";
echo "p1_xy_steps=", $p1->x, ",", $p1->y, ",", $p1->getSteps(), "\n";

$ov = new Point(10, PHP_INT_MAX - 2);
for ($i = 0; $i < 20; $i++) {
    $ov->move(1, 0);
}
$before_x = $ov->x;
$ov->move(5, 10); // overflows $ov->y to float, while $ov->x must advance by exactly 5!
var_dump($before_x, $ov->x, $ov->y, is_float($ov->y), $ov->getSteps());

// 3. Polymorphic subclass ClassId guard on inherited method
$p3 = new Point3D(3, 4, 5);
$ns_sum = 0;
for ($i = 0; $i < 30; $i++) {
    $ns_sum += $p2->normSq();
}
echo "p2_norm_sum=$ns_sum p3_norm=", $p3->normSq(), "\n";

// 4. loop inside an instance method accessing `$this->prop`
$lp = new Point(5, 0);
$acc = $lp->accumulateLoop(200);
echo "loop_acc=$acc loop_steps=", $lp->getSteps(), "\n";

// 5. PHP 8.4 property hooks must never be bypassed
$hb = new HookedBox();
$hres = 0;
for ($i = 0; $i < 25; $i++) {
    $hres = $hb->bump(1);
}
echo "hooked_res=$hres reads=", $hb->reads, "\n";
"#,
        r#"move_dist_dot=0:1:8:32,25:26:2833:432,39:40:7145:656
p1_xy_steps=41,82,40
int(30)
int(35)
float(9.223372036854776E+18)
bool(true)
int(21)
p2_norm_sum=1560 p3_norm=25
loop_acc=21100 loop_steps=200
hooked_res=805306364 reads=50
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn method_updates() {
    super::assert_php(
        r#"<?php
class CheckedInlineAccumulator {
    public int $count = 0;
    public int $position = 5;

    public function bumpAndRead(): int {
        $this->count++;
        return $this->count;
    }

    public function bumpAndAdjust(int $offset): int {
        $this->count++;
        return $this->position + $offset;
    }
}

function checked_inline_read_back(CheckedInlineAccumulator $value, int $rounds): int {
    hrtime(true);
    $last = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $last = $value->bumpAndRead();
    }
    return $last;
}

function checked_inline_adjust(CheckedInlineAccumulator $value, int $rounds): int {
    hrtime(true);
    $last = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $last = $value->bumpAndAdjust($i);
    }
    return $last;
}

$counter = new CheckedInlineAccumulator;
var_dump(checked_inline_read_back($counter, 64), $counter->count);
var_dump(checked_inline_adjust($counter, 100), $counter->count);
$counter->position = PHP_INT_MAX - 50;
try {
    checked_inline_adjust($counter, 100);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($counter->count);
"#,
        r#"int(64)
int(64)
int(104)
int(164)
CheckedInlineAccumulator::bumpAndAdjust(): Return value must be of type int, float returned
int(216)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn mixed_numeric() {
    super::assert_php(
        r#"<?php
function mixed_trajectory(int $steps, float $rate, float $limit): float {
    $position = 0.0;
    for ($i = 0; $i < $steps; ++$i) {
        if ($i < $limit) {
            $position += $rate * $i;
        } else {
            $position -= (float) $i;
        }
    }
    return $position;
}

function mixed_division(float $value, int $scale): float {
    return ($scale + $value) / $scale;
}

$divide = 'mixed_division';
for ($i = 0; $i < 24; ++$i) {
    $divide(8.0, 2);
}
var_dump(mixed_trajectory(6, 1.25, 3.5));
var_dump(mixed_trajectory(3, -0.5, NAN));
var_dump(mixed_division(4.0, PHP_INT_MAX));
try {
    mixed_division(1.0, 0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
"#,
        b"float(-1.5)\nfloat(-3)\nfloat(1)\nDivision by zero\n",
        0,
    );
}

#[test]
fn mixed_objects() {
    super::assert_php(
        r#"<?php

class Node {
    public function __construct(
        public string $kind,
        public mixed $value,
        public ?Node $next = null,
    ) {}

    public function label(): string {
        return $this->kind . ':' . (is_scalar($this->value) ? (string)$this->value : gettype($this->value));
    }
}

function classifyAndWalk(array $records, ?string $prefix = null): array {
    $out = [];
    $count = 0;
    $nulls = 0;
    $strHits = 0;
    foreach ($records as $k => $row) {
        if (!is_array($row) || !isset($row['kind'])) {
            continue;
        }
        $v = $row['val'] ?? null;
        if ($v === null) {
            $nulls++;
            continue;
        }
        if (is_string($v) && preg_match('/^([a-z]+)_(\d+)$/', $v, $m)) {
            $strHits++;
            $node = new Node($row['kind'], $m[1] . '#' . ((int)$m[2] + $count));
            $out[$k] = ($prefix ?? 'p') . '/' . $node->label();
        } elseif (is_int($v)) {
            if ($v < 0) {
                throw new InvalidArgumentException("negative at $k");
            }
            $node = new Node($row['kind'], $v * 2 + 1);
            $out[$k] = $node->label();
        } elseif (is_bool($v)) {
            $out[$k] = $v ? 'yes' : 'no';
        } else {
            $out[$k] = 'other:' . gettype($v);
        }
        $count++;
    }
    return ['count' => $count, 'nulls' => $nulls, 'hits' => $strHits, 'out' => $out];
}

function mixedHotLoop(int $n): array {
    $acc = 0;
    $tags = [];
    for ($i = 0; $i < $n; $i++) {
        $x = ($i % 5 === 0) ? null : (($i % 3 === 0) ? "k_$i" : $i);
        if ($x === null) {
            $acc += 10;
        } elseif (is_int($x)) {
            $acc += $x;
        } elseif (is_string($x) && $x !== 'k_0') {
            $tags[] = substr($x, 2);
        }
    }
    return [$acc, count($tags), $tags[0] ?? null, $tags[count($tags) - 1] ?? null];
}

$records = [
    'a' => ['kind' => 'item', 'val' => 'foo_10'],
    'b' => ['kind' => 'item', 'val' => null],
    'c' => ['kind' => 'num', 'val' => 7],
    'd' => ['kind' => 'flag', 'val' => true],
    'e' => ['kind' => 'flag', 'val' => false],
    'f' => ['kind' => 'arr', 'val' => [1, 2]],
    'skip' => 'not-array',
];

$last = null;
for ($i = 0; $i < 45; $i++) {
    $last = classifyAndWalk($records, $i % 2 === 0 ? 'even' : null);
}
var_dump($last);

try {
    classifyAndWalk(['bad' => ['kind' => 'num', 'val' => -5]]);
} catch (InvalidArgumentException $e) {
    var_dump($e->getMessage(), $e->getTrace()[0]['function']);
}

// Single-call hot mixed loop
var_dump(mixedHotLoop(120));
"#,
        r#"array(4) {
  ["count"]=>
  int(5)
  ["nulls"]=>
  int(1)
  ["hits"]=>
  int(1)
  ["out"]=>
  array(5) {
    ["a"]=>
    string(16) "even/item:foo#10"
    ["c"]=>
    string(6) "num:15"
    ["d"]=>
    string(3) "yes"
    ["e"]=>
    string(2) "no"
    ["f"]=>
    string(11) "other:array"
  }
}
string(15) "negative at bad"
string(15) "classifyAndWalk"
array(4) {
  [0]=>
  int(4080)
  [1]=>
  int(32)
  [2]=>
  string(1) "3"
  [3]=>
  string(3) "117"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_call_overflow() {
    super::assert_php(
        super::shared::INTERPRETER_NESTED_CALL_OVERFLOW,
        r#"int(24650)
int(500)
int(51)
int(3037000501)
float(9.22337203700025E+18)
int(65)
int(64)
int(3)
string(14) "Modulo by zero"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_calls_array_append() {
    super::assert_php(
        r#"<?php

function make_key(string $ns, int $id, bool $flag): string {
    $tag = $flag ? 'even' : 'odd';
    return "{$ns}:{$id}:{$tag}";
}

function pick_label(int $x): string {
    if ($x === 0) {
        return "zero";
    }
    if ($x > 0) {
        return "pos";
    }
    return "neg";
}

function build_entry(string $ns, int $id): string {
    $k = make_key($ns, $id, ($id & 1) === 0);
    $l = pick_label(($id % 3) - 1);
    return "[{$k}=>{$l}]";
}

function inner_div(int $a, int $b): int {
    return intdiv($a, $b);
}

function outer_div(int $x, int $y): int {
    return inner_div($x * 2, $y) + 1;
}

function ping(int $n): int {
    return $n <= 0 ? 0 : pong($n - 1) + 1;
}

function pong(int $n): int {
    return $n <= 0 ? 0 : ping($n - 1) + 2;
}

function check_assoc(array $m, string $k): int {
    $s = 0;
    if (array_key_exists($k, $m)) {
        $s += 10;
    }
    if (key_exists('null_val', $m)) {
        $s += 100;
    }
    if (isset($m['null_val'])) {
        $s += 1000;
    }
    return $s;
}

$total_len = 0;
$sample = '';
for ($i = 0; $i < 200; $i++) {
    $e = build_entry('svc', $i);
    $total_len += strlen($e);
    if ($i === 0 || $i === 1 || $i === 199) {
        $sample .= $e . ';';
    }
}
echo "depth2: len={$total_len} sample={$sample}\n";

$dsum = 0;
try {
    for ($i = 1; $i <= 60; $i++) {
        $d = ($i === 55) ? 0 : (($i % 5) + 1);
        $dsum += outer_div($i, $d);
    }
} catch (DivisionByZeroError $e) {
    $frames = array_map(fn($f) => $f['function'], $e->getTrace());
    echo "depth2_div0: dsum={$dsum} msg={$e->getMessage()} trace=" . implode('->', $frames) . "\n";
}

$mrec = 0;
for ($i = 0; $i < 50; $i++) {
    $mrec += ping($i % 6);
}
echo "mrec: {$mrec}\n";

// 4. Packed-array push ($arr[] = $v) for int, float, bool + COW isolation + sparse input.
$ints = [];
$floats = [];
$bools = [];
for ($i = 0; $i < 120; $i++) {
    $ints[] = $i * 3;
    $floats[] = $i * 0.5;
    $bools[] = ($i & 1) === 0;
}
$snap = $ints;
for ($i = 0; $i < 80; $i++) {
    $ints[] = $i + 1000;
}
echo "push: ints=" . count($ints) . " snap=" . count($snap) . " sum_i=" . array_sum($ints) . " sum_f=" . array_sum($floats) . " b=" . ($bools[0] ? 1 : 0) . ($bools[1] ? 1 : 0) . "\n";

$sparse = [10 => 1];
for ($i = 0; $i < 60; $i++) {
    $sparse[] = $i;
}
echo "sparse: count=" . count($sparse) . " last=" . $sparse[69] . "\n";

// 5. array_key_exists / key_exists (null values, numeric strings, packed holes).
$map = ['a' => 1, 'null_val' => null, 12 => 'twelve'];
$keys = ['a', 'missing', '12', 'null_val'];
$kscore = 0;
for ($i = 0; $i < 100; $i++) {
    $k = $keys[$i & 3];
    $kscore += check_assoc($map, $k);
}
$packed = [10, 20, 30, 40, 50, 60];
unset($packed[3]);
$pexists = 0;
for ($i = 0; $i < 80; $i++) {
    if (array_key_exists($i % 8, $packed)) {
        $pexists++;
    }
}
echo "key_exists: kscore={$kscore} pexists={$pexists}\n";

// 6. array_sum (int, float, overflow-to-float, empty-array int(0), hole skip).
$s_int = 0;
$s_flt = 0.0;
for ($i = 0; $i < 60; $i++) {
    $s_int += array_sum($packed);
    $s_flt += array_sum($floats);
}
echo "array_sum: int={$s_int} flt={$s_flt}\n";

$ovf_arr = [PHP_INT_MAX - 5, 10];
$ovf_res = 0;
for ($i = 0; $i < 40; $i++) {
    $cur = ($i === 38) ? $ovf_arr : $packed;
    $ovf_res = array_sum($cur);
}
var_dump($ovf_res);

$empty_flt = [];
for ($i = 0; $i < 40; $i++) {
    $cur = ($i === 38) ? $empty_flt : $floats;
    $r = array_sum($cur);
    if ($i === 38) {
        var_dump($r);
    }
}
"#,
        r#"depth2: len=3657 sample=[svc:0:even=>neg];[svc:1:odd=>zero];[svc:199:odd=>zero];
depth2_div0: dsum=1356 msg=Division by zero trace=intdiv->inner_div->outer_div
mrec: 169
push: ints=200 snap=120 sum_i=104580 sum_f=3570 b=10
sparse: count=61 last=58
key_exists: kscore=10750 pexists=50
array_sum: int=10200 flt=214200
int(170)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_foreach_cursor() {
    super::assert_php(
        r#"<?php
function checked_nested_total(array $items): void {
    $total = 0;
    for ($round = 0; $round < 64; ++$round) {
        foreach ($items as $key => $item) {
            $total += $key + (int)$item;
        }
    }
    var_dump($total, $key, $item, $items[61]);
}

$items = range(1, 96);
checked_nested_total($items);
$items[61] = 0.5;
checked_nested_total($items);
"#,
        b"int(589824)\nint(95)\nint(96)\nint(62)\nint(585856)\nint(95)\nint(96)\nfloat(0.5)\n",
        0,
    );
}

#[test]
fn numeric_builtins() {
    super::assert_php(
        r#"<?php
function math_abs_int(int $value): int|float {
    return abs($value);
}

function math_div(int $left, int $right): int {
    return intdiv($left, $right);
}

function math_sqrt(float $value): float {
    return sqrt($value);
}

function math_round(float $value, bool $up): float {
    if ($up) {
        return ceil($value);
    }
    return floor($value);
}

function math_extreme(int $left, int $right, bool $minimum): int {
    if ($minimum) {
        return min($left, $right);
    }
    return max($left, $right);
}

function math_abs_float(float $value): float {
    return abs($value);
}

function math_class(float $value): int {
    if (is_nan($value)) {
        return 1;
    }
    if (is_infinite($value)) {
        return 2;
    }
    return is_finite($value) ? 3 : 4;
}

function math_int_finite(int $value): bool {
    return is_finite($value);
}

$absInt = 'math_abs_int';
$divide = 'math_div';
$sqrt = 'math_sqrt';
$round = 'math_round';
$extreme = 'math_extreme';
$absFloat = 'math_abs_float';
$classify = 'math_class';
$intFinite = 'math_int_finite';
for ($i = 0; $i < 320; ++$i) {
    $absInt(-3);
    $divide(-7, 3);
    $sqrt(4.0);
    $round(1.25, true);
    $extreme(2, 3, true);
    $absFloat(-1.25);
    $classify(1.0);
    $intFinite(7);
}

var_dump($absInt(PHP_INT_MIN), $divide(-7, 3), $intFinite(PHP_INT_MAX));
foreach ([[1, 0], [PHP_INT_MIN, -1]] as [$left, $right]) {
    try {
        $divide($left, $right);
    } catch (ArithmeticError $error) {
        echo $error::class, ': ', $error->getMessage(), "\n";
    }
}

$nan = unpack('E', hex2bin('fff800000000002a'))[1];
$subnormal = unpack('E', hex2bin('0000000000000001'))[1];
var_dump($classify($nan), $classify(-INF), $classify($subnormal), $classify(-0.0));
var_dump(is_nan($sqrt(-1.0)), is_nan($round($nan, false)));
var_dump($round(-0.125, false), $round(1.25, true));
var_dump($extreme(PHP_INT_MIN, PHP_INT_MAX, true), $extreme(PHP_INT_MIN, PHP_INT_MAX, false));
foreach ([$sqrt(-0.0), $round(-0.125, true), $absFloat(-0.0), $absFloat($nan)] as $value) {
    echo bin2hex(pack('E', $value)), "\n";
}
"#,
        r#"float(9.223372036854776E+18)
int(-2)
bool(true)
DivisionByZeroError: Division by zero
ArithmeticError: Division of PHP_INT_MIN by -1 is not an integer
int(1)
int(2)
int(3)
int(3)
bool(true)
bool(true)
float(-1)
float(2)
int(-9223372036854775808)
int(9223372036854775807)
8000000000000000
8000000000000000
0000000000000000
7ff800000000002a
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn numeric_dispatch() {
    super::assert_php(
        super::shared::INTERPRETER_NUMERIC_DISPATCH,
        r#"string(16) "0000000000000000"
string(16) "0000000000000000"
string(16) "8000000000000000"
int(2)
string(16) "8000000000000000"
string(16) "0000000000000000"
string(16) "0000000000000000"
string(16) "0000000000000000"
int(2)
string(16) "0000000000000000"
string(16) "4025800000000000"
string(16) "402b000000000000"
string(16) "402e000000000000"
int(3)
string(16) "4016000000000000"
string(16) "4030e00000000000"
string(16) "4037800000000000"
string(16) "4031800000000000"
int(0)
string(16) "4017000000000000"
string(16) "405b500000000000"
string(16) "4047c00000000000"
string(16) "4066900000000000"
int(2)
string(16) "4056900000000000"
string(16) "43f4000000000000"
string(16) "43f8000000000000"
string(16) "43f0000000000000"
int(0)
int(9223372036854775806)
string(16) "c3f4000000000000"
string(16) "c3f8000000000000"
string(16) "43f0000000000000"
int(3)
string(16) "c3e0000000000000"
string(16) "43f4000000000000"
string(16) "43f8000000000000"
string(16) "4400000000000000"
int(0)
int(9223372036854775805)
string(16) "c3f4000000000000"
string(16) "c3f8000000000000"
string(16) "c400000000000000"
int(3)
int(-9223372036854775805)
string(16) "43f4000000000000"
string(16) "43f8000000000000"
string(16) "43e0000000000000"
int(0)
string(16) "43e0000000000000"
string(16) "4350000000000000"
int(45035996273704963)
string(16) "46a0000000000000"
int(0)
int(1)
string(3) "nan"
string(3) "nan"
string(16) "fff0000000000000"
int(0)
string(16) "7ff0000000000000"
string(3) "nan"
string(3) "nan"
string(3) "nan"
int(0)
string(3) "nan"
string(3) "nan"
string(3) "nan"
string(3) "nan"
int(0)
string(3) "nan"
string(16) "4004000000000000"
int(3)
int(0)
int(0)
int(1)
string(16) "4012000000000000"
int(7)
int(4)
int(2)
int(2)
string(16) "401b000000000000"
string(16) "4023000000000000"
string(16) "4014000000000000"
int(2)
string(16) "4004000000000000"
string(16) "c008000000000000"
int(-4)
int(0)
int(3)
int(-2)
string(16) "4022c00000000000"
string(16) "402d000000000000"
string(16) "4024000000000000"
int(0)
string(16) "4006000000000000"
string(16) "4008000000000000"
int(4)
int(0)
int(3)
int(2)
float(5.5)
float(5.5)
Unsupported operand types: int * array
float(12.25)
int(17)
int(-12)
int(3)
array(4) {
  [0]=>
  float(4.5)
  [1]=>
  float(4.5)
  [2]=>
  float(6.5)
  [3]=>
  float(6.5)
}
array(4) {
  [0]=>
  float(1.8446744073709552E+19)
  [1]=>
  float(1.8446744073709552E+19)
  [2]=>
  float(1.8446744073709552E+19)
  [3]=>
  float(1.8446744073709552E+19)
}
float(9.223372036854776E+18)
float(2.5)
int(9)
Cannot assign float to reference held by property NumericTarget::$number of type int
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn numeric_errors() {
    super::assert_php(
        r#"<?php
declare(strict_types=1);

// 1. Float division by zero must throw DivisionByZeroError
function div_loop(int $n, float $start): float {
    $s = 0.0;
    for ($i = $n; $i >= 0; $i--) {
        $s += $start / $i;
    }
    return $s;
}
try {
    div_loop(100, 10.0);
} catch (DivisionByZeroError $e) {
    echo "div0=", $e->getMessage(), "\n";
}

// 2. Modulo by zero & PHP_INT_MIN % -1 === 0
function mod_check(int $a, int $b): int {
    $acc = 0;
    for ($i = 0; $i < 100; $i++) {
        $acc = $a % $b;
    }
    return $acc;
}
var_dump(mod_check(PHP_INT_MIN, -1));
try {
    mod_check(10, 0);
} catch (DivisionByZeroError $e) {
    echo "mod0=", $e->getMessage(), "\n";
}

// 3. Negative shift & >=64 shift
function shift_check(int $x, int $s): int {
    $r = 0;
    for ($i = 0; $i < 100; $i++) {
        $r = $x << $s;
    }
    return $r;
}
var_dump(shift_check(1, 64));
var_dump(shift_check(1, 3));
try {
    shift_check(1, -1);
} catch (ArithmeticError $e) {
    echo "negshift=", $e->getMessage(), "\n";
}

// 4. NaN comparisons and PHP 8.5 NaN-to-bool warning
function nan_ops(float $x): int {
    $c = 0;
    for ($i = 0; $i < 50; $i++) {
        if ($x <= 4.0) { $c += 1; }
        if ($x === $x) { $c += 2; }
        if ($x !== $x) { $c += 4; }
        $c += ($x <=> 1.0);
    }
    return $c;
}
echo "nan_ops=", nan_ops(NAN), "\n";

function nan_to_bool(float $x): bool {
    $r = false;
    for ($i = 0; $i < 5; $i++) {
        $r = (bool)$x;
    }
    return $r;
}
var_dump(nan_to_bool(1.5));
var_dump(nan_to_bool(NAN));
"#,
        r#"div0=Division by zero
int(0)
mod0=Modulo by zero
int(0)
int(8)
negshift=Bit shift by negative number
nan_ops=250
bool(true)

Warning: unexpected NAN value was coerced to bool in /case.php on line 65

Warning: unexpected NAN value was coerced to bool in /case.php on line 65

Warning: unexpected NAN value was coerced to bool in /case.php on line 65

Warning: unexpected NAN value was coerced to bool in /case.php on line 65

Warning: unexpected NAN value was coerced to bool in /case.php on line 65
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn numeric_intrinsics() {
    super::assert_php(
        r#"<?php
function checked_root_sum(int $count): float {
    $sum = 0.0;
    for ($i = 0; $i < $count; ++$i) {
        $root = sqrt($i);
        if (is_finite($root)) {
            $sum += $root;
        }
    }
    return $sum;
}

function checked_numeric_abs(int $value) {
    return abs($value);
}

function checked_numeric_intdiv(int $left, int $right): int {
    return intdiv($left, $right);
}

function checked_non_finite(float $value): bool {
    if (is_nan($value)) {
        return true;
    }
    return is_infinite($value);
}

$abs = 'checked_numeric_abs';
$divide = 'checked_numeric_intdiv';
$nonfinite = 'checked_non_finite';
for ($i = 0; $i < 24; ++$i) {
    $abs(-4);
    $divide(42, 2);
    $nonfinite(0.0);
}
var_dump(checked_root_sum(4));
var_dump(checked_numeric_abs(-4), checked_numeric_abs(PHP_INT_MIN));
var_dump(checked_non_finite(NAN), checked_non_finite(INF), checked_non_finite(3.0));
try {
    checked_numeric_intdiv(1, 0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
try {
    checked_numeric_intdiv(PHP_INT_MIN, -1);
} catch (ArithmeticError $error) {
    echo $error->getMessage(), "\n";
}
"#,
        r#"float(4.146264369941973)
int(4)
float(9.223372036854776E+18)
bool(true)
bool(true)
bool(false)
Division by zero
Division of PHP_INT_MIN by -1 is not an integer
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn object_string_operations() {
    super::assert_php(
        r#"<?php

$s = "abcXYZ";
$c = $s[0];
debug_zval_dump($c);

class HybridCursor {
    public array $items;
    public int $pos = 0;
    public int $acc = 0;
    public string $cur = "";
    public string $buf = "HelloWorld0123456789";

    public function __construct(array $items) {
        $this->items = $items;
    }

    public function step(): int {
        $sum = 0;
        $n = count($this->items);
        $blen = strlen($this->buf);
        for ($i = 0; $i < 200; $i++) {
            $this->pos = $i % $n;
            $s = $this->items[$this->pos];
            $this->cur = $s;
            $ch = $this->buf[$i % $blen];
            $this->acc += ord($ch) + strlen($this->cur);
            $this->pos++;
            $sum += $this->acc + $this->pos;
            $this->cur = "const_str";
            $this->acc -= 1;
            --$this->pos;
        }
        return $sum + count($this->items);
    }
}

class HybridMagicSet {
    public string $val = "init";
    public array $log = [];
    public function __set(string $k, mixed $v): void {
        $this->log[] = "$k=$v";
    }
    public function run(): void {
        for ($i = 0; $i < 80; $i++) {
            $this->val = "s$i";
            if ($i === 50) {
                unset($this->val);
            }
        }
    }
}

class HybridOverflow {
    public int|float $n = PHP_INT_MAX - 2;
    public function bump(): void {
        for ($i = 0; $i < 60; $i++) {
            $this->n++;
        }
    }
    public function addBig(): void {
        $this->n = PHP_INT_MAX - 10;
        for ($i = 0; $i < 60; $i++) {
            $this->n += 5;
        }
    }
}

class HybridTypedErr {
    public int $x = 1;
    public function badAssign(): void {
        for ($i = 0; $i < 60; $i++) {
            $this->x = ($i === 55) ? "oops" : $i;
        }
    }
}

$cur = new HybridCursor(["alpha", "beta", "gamma", "delta"]);
echo "cursor=" . $cur->step() . " acc=" . $cur->acc . " cur=" . $cur->cur . "\n";

$m = new HybridMagicSet();
$m->run();
echo "magic_count=" . count($m->log) . " first=" . ($m->log[0] ?? '') . " last=" . end($m->log) . "\n";

$ov = new HybridOverflow();
$ov->bump();
var_dump($ov->n);
$ov->addBig();
var_dump($ov->n);

try {
    (new HybridTypedErr())->badAssign();
} catch (TypeError $e) {
    echo "caught=" . get_class($e) . "\n";
}

function hybridStrEdges(string $s): string {
    $out = "";
    for ($i = 0; $i < 60; $i++) {
        $idx = ($i < 55) ? ($i % strlen($s)) : -1;
        $out .= $s[$idx];
    }
    return $out;
}
echo "edges=" . hybridStrEdges("abcd") . "\n";
"#,
        r#"string(1) "a" interned
cursor=1651124 acc=16200 cur=const_str
magic_count=29 first=val=s51 last=val=s79
float(9.223372036854776E+18)
float(9.223372036854776E+18)
caught=TypeError
edges=abcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcddddd
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_integer_branch() {
    super::assert_php(
        r#"<?php
function split_path($value, $carry) {
    $local = $carry + 1;
    if ($value <= 10) {
        return $local + $value;
    }
    return $local * $value;
}

for ($i = 0; $i < 24; $i++) {
    $answer = split_path($i, 2);
    if ($i === 3 || $i === 15) {
        var_dump($answer);
    }
}
var_dump(split_path(PHP_INT_MAX, 2));
var_dump(split_path(PHP_INT_MIN, -2));
var_dump(split_path(4, 8));
"#,
        b"int(6)\nint(45)\nfloat(2.7670116110564327E+19)\nfloat(-9.223372036854776E+18)\nint(13)\n",
        0,
    );
}

#[test]
fn owned_mutable_strings() {
    super::assert_php(
        super::shared::INTERPRETER_OWNED_MUTABLE_STRINGS,
        b"00ff307c00ff3000ff303a363a31\nAaBbCcDdEe\n00ff30:00ff\nDivision by zero\n00ff30\n",
        0,
    );
}

#[test]
fn owned_string_inspection() {
    super::assert_php(
        super::shared::INTERPRETER_OWNED_STRING_INSPECTION,
        r#"int(33152)
int(0)
int(2)
int(1)
int(1)
int(16386)
int(2097152)
int(8192)
int(8192)
int(256)
int(1)

Deprecated: ord(): Providing an empty string is deprecated in /case.php on line 3

Deprecated: ord(): Providing a string that is not one byte long is deprecated. Use ord($str[0]) instead in /case.php on line 3
int(0)
int(257)
"#.as_bytes(),
        0,
    );
}

#[test]
fn packed_array_writes() {
    super::assert_php(
        r#"<?php
function checked_packed_store(array $items, int $index, int $value) {
    $items[$index] = $value;
    return $items[$index];
}

function checked_packed_add(array $items, int $index, int $value) {
    $items[$index] += $value;
    return $items[$index];
}

function checked_float_store(array $items, int $index, float $value): float {
    $items[$index] = $value;
    return $items[$index];
}

function checked_increment_packed(array $items, int $length): int {
    hrtime(true);
    $snapshot = $items;
    for ($i = 0; $i < $length; ++$i) {
        $items[$i] += 1;
    }
    $last = $length - 1;
    return $items[$last] - $snapshot[$last];
}

$items = [4, 5, 6];
$floats = [1.0, 2.0];
$store = 'checked_packed_store';
$add = 'checked_packed_add';
$floatStore = 'checked_float_store';
for ($i = 0; $i < 24; ++$i) {
    $store($items, 1, 8);
    $add($items, 1, 8);
    $floatStore($floats, 1, -0.0);
}
var_dump(checked_packed_store($items, 1, 8), checked_packed_add($items, 1, 8), $items[1]);
var_dump(checked_float_store($floats, 1, -0.0), $floats[1]);
var_dump(checked_packed_store($items, 5, 99), count($items));
$linked = 14;
$references = [4, &$linked, 6];
var_dump(checked_packed_store($references, 1, 31), $linked);
var_dump(checked_packed_add([4, PHP_INT_MAX, 6], 1, 1));
$range = range(1, 100);
var_dump(checked_increment_packed($range, 100), $range[99]);
"#,
        r#"int(8)
int(13)
int(5)
float(-0)
float(2)
int(99)
int(3)
int(31)
int(31)
float(9.223372036854776E+18)
int(1)
int(100)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn packed_arrays() {
    super::assert_php(
        super::shared::INTERPRETER_PACKED_ARRAYS,
        r#"sum=12502500
dot=749375.625
primes=1229
cow_orig=110 cow_copy=10
float(301.5)

Warning: Undefined array key 100 in /case.php on line 72
oob_sum=100
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn packed_foreach() {
    super::assert_php(
        super::shared::INTERPRETER_PACKED_FOREACH,
        r#"fe_sum=12502500
fe_kv=333333000
fe_float=1500
top_fe=5000
float(601.5)
float(601.5)
sparse_k=8 sparse_v=120
empty=0
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_index() {
    super::assert_php(
        super::shared::INTERPRETER_PROPERTY_INDEX,
        r#"int(14200)
int(8)
int(1)
int(10)
int(10)
int(20)
int(10)
NULL
int(10)
bool(false)
int(10)
float(0.25)
int(10)
Undefined array key 5
NULL
int(91)
Undefined array key -1
NULL
int(91)
Undefined array key 9223372036854775807
NULL
int(91)
int(10)
int(10)
Undefined array key "id"
NULL
int(91)
Implicit conversion from float 1.5 to int loses precision
int(20)
int(91)
string(9) "TypeError"
int(10)
Using null as an array offset is deprecated, use an empty string instead
Undefined array key ""
NULL
int(91)
array(1) {
  [0]=>
  int(33)
}
array(1) {
  [0]=>
  int(12)
}
string(3) "abc"
int(7)
int(42)
int(77)
int(17)
int(29)
string(1) "b"
int(34)
int(600)
int(42)
int(1)
type error
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn read_only_arrays() {
    super::assert_php(
        r#"<?php
function checked_int_lookup(array $values, int $index) {
    return $values[$index];
}

function checked_float_lookup(array $values, int $index) {
    return $values[$index];
}

function checked_bool_lookup(array $values, int $index) {
    return $values[$index];
}

function checked_assoc_count(array $values): int {
    return count($values) + sizeof($values);
}

function checked_packed_sum(array $values, int $length): int {
    hrtime(true);
    $sum = 0;
    for ($i = 0; $i < $length; ++$i) {
        $sum += $values[$i];
    }
    return $sum;
}

$integers = [11, 22, 33];
$floats = [2.0, -0.0, 3.0];
$booleans = [false, true, false];
$assoc = ['one' => 1, 'two' => [2], 'three' => 3];
$readInt = 'checked_int_lookup';
$readFloat = 'checked_float_lookup';
$readBool = 'checked_bool_lookup';
$size = 'checked_assoc_count';
for ($i = 0; $i < 24; $i++) {
    $readInt($integers, 1);
    $readFloat($floats, 1);
    $readBool($booleans, 1);
    $size($assoc);
}
var_dump(checked_int_lookup($integers, 1));
var_dump(checked_float_lookup($floats, 1), checked_bool_lookup($booleans, 1));
var_dump(checked_assoc_count($assoc));

$linked = 44;
$references = [11, &$linked, 33];
var_dump(checked_int_lookup($references, 1));
$linked = 55;
var_dump(checked_int_lookup($references, 1), checked_int_lookup([11, 2.25, 33], 1));
set_error_handler(function ($kind, $message) {
    echo $message, "\n";
    return true;
});
var_dump(checked_int_lookup($integers, -1));
restore_error_handler();
var_dump(checked_packed_sum(range(1, 100), 100), $integers[1], $references[1]);
"#,
        r#"int(22)
float(-0)
bool(true)
int(6)
int(44)
int(55)
float(2.25)
Undefined array key -1
NULL
int(5050)
int(22)
int(55)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn read_only_methods() {
    super::assert_php(
        r#"<?php
class CheckedInlinePoint {
    public function __construct(public int $position) {}

    public function adjusted(int $offset): int {
        return $this->position + $offset;
    }
}

function checked_inline_method_loop(CheckedInlinePoint $point, int $rounds, int $offset): int {
    hrtime(true);
    $value = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        $argument = $offset + $i;
        $value = $point->adjusted($argument);
    }
    return $value;
}

$first = new CheckedInlinePoint(7);
$second = new CheckedInlinePoint(12);
var_dump(checked_inline_method_loop($first, 100, 3));
var_dump(checked_inline_method_loop($second, 4, -2));
$first->position = PHP_INT_MAX - 50;
try {
    checked_inline_method_loop($first, 100, 0);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($first->position, $second->position);
"#,
        r#"int(109)
int(13)
CheckedInlinePoint::adjusted(): Return value must be of type int, float returned
int(9223372036854775757)
int(12)
"#
        .as_bytes(),
        0,
    );
}

// PHP returns the host memcmp result for unequal prefixes. On aarch64
// glibc can return just the sign for multi-byte operands.
fn binary_comparison(left: &[u8], right: &[u8]) -> i32 {
    // LLVM can fold comparisons of constant bytes to their sign even
    // with a runtime length. PHP exposes the libc result's magnitude.
    let (left, right) = std::hint::black_box((left, right));
    let len = left.len().min(right.len());
    // SAFETY: both inputs contain at least len initialized bytes.
    unsafe { libc::memcmp(left.as_ptr().cast(), right.as_ptr().cast(), len) }
}

#[test]
fn read_only_strings() {
    let cmp = binary_comparison(b"\0\xff", b"\0\x01");
    super::assert_php(
        r#"<?php
function checked_has_bytes(string $value): bool {
    return str_contains($value, "\0\xff");
}

function checked_prefix(string $value): bool {
    return str_starts_with($value, "A\0");
}

function checked_suffix(string $value): bool {
    return str_ends_with($value, "\xffB");
}

function checked_length(string $value): int {
    return strlen($value);
}

function checked_first_byte(string $value): int {
    return ord($value);
}

function checked_binary_compare(string $left, string $right): int {
    return strcmp($left, $right);
}

foreach (['checked_has_bytes', 'checked_prefix', 'checked_suffix',
          'checked_length', 'checked_first_byte'] as $read) {
    for ($i = 0; $i < 24; ++$i) {
        $read("\xff");
    }
}
$compare = 'checked_binary_compare';
for ($i = 0; $i < 24; ++$i) {
    $compare("\0\xff", "\0\x01");
}

var_dump(checked_has_bytes("A\0\xffB"), checked_has_bytes("A\xffB"));
var_dump(checked_prefix("A\0\xffB"), checked_suffix("A\0\xffB"));
var_dump(checked_length("A\0\xffB"), checked_first_byte("\xff"));
var_dump(checked_binary_compare("\0\xff", "\0\x01"));
set_error_handler(function ($kind, $message) {
    echo $message, "\n";
    return true;
});
var_dump(checked_first_byte("AB"));
restore_error_handler();
"#,
        format!(
            r#"bool(true)
bool(false)
bool(true)
bool(true)
int(4)
int(255)
int({cmp})
ord(): Providing a string that is not one byte long is deprecated. Use ord($str[0]) instead
int(65)
"#
        )
        .as_bytes(),
        0,
    );
}

#[test]
fn recursion_and_aliases() {
    super::assert_php(
        r#"<?php

// 1. Polymorphic calls to the same untyped function
function add_any($a, $b) {
    $r = $a + $b;
    return $r;
}
for ($i = 0; $i < 40; $i++) {
    $x = add_any($i, 1);
}
var_dump($x);
var_dump(add_any(1.5, 2.25));
var_dump(add_any("10", "25"));

// 2. Variable aliased by reference inside a loop (must NOT break reference!)
$a = 0;
$ref = &$a;
for ($i = 0; $i < 200; $i++) {
    $a += 2;
}
echo "ref=$ref a=$a\n";

// 3. Reassignment to non-scalar after a hot scalar loop
$s = 0;
for ($i = 0; $i < 200; $i++) {
    $s += $i;
}
$s = "done:$s";
echo "$s\n";

// 4. Deep recursion preserves the result.
function sum_down(int $n): int {
    if ($n <= 0) {
        return 0;
    }
    return $n + sum_down($n - 1);
}
for ($i = 0; $i < 20; $i++) {
    $small = sum_down(5);
}
echo "deep=", sum_down(700), "\n";
"#,
        b"int(40)\nfloat(3.75)\nint(35)\nref=400 a=400\ndone:19900\ndeep=245350\n",
        0,
    );
}

#[test]
fn referenced_offsets() {
    super::assert_php(
        super::shared::INTERPRETER_REFERENCED_OFFSETS,
        r#"int(71450)
int(4)
set 61 61 61
empty 30 30 30
set 00 00 00
set ff ff ff
absent 6d697373696e67 6d697373696e67 Uninitialized string offset 4

set ff ff ff
set 00 00 00
set 61 61 61
absent 6d697373696e67 6d697373696e67 Uninitialized string offset -5

absent 6d697373696e67 6d697373696e67 Uninitialized string offset -9223372036854775808

absent 6d697373696e67 6d697373696e67 Uninitialized string offset 9223372036854775807

absent 6d697373696e67 6d697373696e67 Uninitialized string offset 4294967296

absent 6d697373696e67 6d697373696e67 Uninitialized string offset -4294967300

empty 30 30 30
absent 6d697373696e67 6d697373696e67 TypeError
Implicit conversion from float 1.5 to int loses precision
Implicit conversion from float 1.5 to int loses precision
empty 30 30 String offset cast occurred
30
empty 30 30 String offset cast occurred
30
set 61 61 String offset cast occurred
61
absent TypeError
string(3) "set"
int(7)
int(7)
string(3) "set"
int(4)
int(4)
string(3) "set"
int(4)
int(4)
string(6) "absent"
string(7) "missing"
NULL
Undefined array key 2
string(6) "absent"
string(7) "missing"
NULL
Undefined array key "missing"
string(6) "absent"
string(7) "missing"
NULL
Uninitialized string offset 9
string(0) ""
string(1) "d"
string(7) "changed"
int(-1)
int(7)
int(99)
int(2070)
Undefined array key -1
NULL
string(6) "absent"
bool(false)
int(3)
int(3)
bool(true)
int(7)
int(7)
bool(true)
NULL
string(6) "absent"
bool(false)
string(5) "entry"
string(5) "entry"
bool(true)
array(1) {
  [0]=>
  string(5) "value"
}
array(1) {
  [0]=>
  string(5) "value"
}
bool(true)
Undefined array key 5
NULL
string(6) "absent"
bool(false)
Undefined array key 9223372036854775807
NULL
string(6) "absent"
bool(false)
Undefined array key 1
NULL
bool(false)
string(6) "absent"
array(1) {
  [0]=>
  string(5) "value"
}
int(99)
int(101)
string(4) "hash"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn rope_interpolation() {
    super::assert_php(
        super::shared::INTERPRETER_ROPE_INTERPOLATION,
        r#"loop_len=3556 crc=3429376207
self_concat_len=128 snap_len=64 eq=1
fn_len=1722 fn_crc=1989746519
prec6=[7:pi|score=3.14159|active=1]
prec14=[7:pi|score=3.1415926535|active=1]

Warning: unexpected NAN value was coerced to string in /case.php on line 43
nan_len=304 has_nan=1
n=-9223372036854775808
n=-1
n=0
n=1
n=9223372036854775807
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn scalar_branch_blocks() {
    super::assert_php(
        r#"<?php
function branch_loop(int $limit, int $stop, int $sum): void {
    hrtime(true);
    for ($i = 0; $i < $limit; ++$i) {
        if (($i & 1) == 0) {
            $sum += $i;
        } else {
            $sum -= $i;
        }
        if ($i == $stop) {
            break;
        }
    }
    var_dump($i, $sum);
}

branch_loop(100, 64, 0);
branch_loop(5, -1, PHP_INT_MAX - 1);
"#,
        b"int(64)\nint(32)\nint(5)\nfloat(9.223372036854776E+18)\n",
        0,
    );
}

#[test]
fn scalar_functions() {
    super::assert_php(
        r#"<?php

function scalar_leaf_total(int $value) {
    $saved = $value & 7;
    $value += 9;
    return $value + $saved;
}

function scalar_leaf_select(bool $choose, int $value): int {
    if ($choose) {
        return $value ^ 7;
    }
    return $value - 3;
}

function scalar_leaf_compare(int $left, int $right): bool {
    return $left < $right;
}

$total = 'scalar_leaf_total';
$select = 'scalar_leaf_select';
$compare = 'scalar_leaf_compare';
for ($i = 0; $i < 320; ++$i) {
    $total($i);
    $select(true, $i);
    $compare($i, 10);
}

$value = 20;
$alias =& $value;
var_dump($total($alias), $value);
var_dump($select(true, 20), $select(false, 20));
var_dump($compare(3, 10), $compare(20, 10));
var_dump($total(PHP_INT_MAX));
var_dump($total(20));

$reflect = new ReflectionFunction($total);
var_dump($reflect->invoke(20), $reflect->invoke(PHP_INT_MAX));
try {
    $total([]);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

class ScalarLeafReceiver {
    public function read(int $value): int {
        return $value ^ 11;
    }

    public function __destruct() {
        echo "retired\n";
    }
}

$receiver = new ScalarLeafReceiver();
$method = 'read';
for ($i = 0; $i < 24; ++$i) {
    $receiver->$method($i);
}
var_dump($receiver->$method(3));
var_dump((new ScalarLeafReceiver())->$method(3));
unset($receiver);
"#,
        r#"int(33)
int(20)
int(19)
int(17)
bool(true)
bool(false)
float(9.223372036854776E+18)
int(33)
int(33)
float(9.223372036854776E+18)
scalar_leaf_total(): Argument #1 ($value) must be of type int, array given, called in /case.php on line 40
int(8)
retired
int(8)
retired
"#.as_bytes(),
        0,
    );
}

#[test]
fn scalar_helpers() {
    super::assert_php(
        r#"<?php
function checked_inline_add(int $left, int $right) {
    return $left + $right;
}

function checked_inline_wrapper(int $left, int $right) {
    $value = 0;
    for ($i = 0; $i < 1; ++$i) {
        $value = checked_inline_add($left, $right);
    }
    return $value + 3;
}

function checked_inline_square(int $value) {
    return $value * $value;
}

function checked_helper_loop(int $limit): int {
    hrtime(true);
    $sum = 0;
    for ($i = 0; $i < $limit; ++$i) {
        $square = checked_inline_square($i);
        $sum += $square;
    }
    return $sum;
}

var_dump(checked_inline_wrapper(7, 3));
var_dump(checked_inline_wrapper(PHP_INT_MAX, 1));
var_dump(checked_helper_loop(100));
"#,
        b"int(13)\nfloat(9.223372036854776E+18)\nint(328350)\n",
        0,
    );
}

#[test]
fn scalar_kernels() {
    super::assert_php(
        r#"<?php
declare(strict_types=1);

// 1. Hot top-level loop
$sum = 0;
for ($i = 0; $i < 10000; $i++) {
    $sum += ($i * 3) ^ ($i >> 1);
}
echo "loop=$sum\n";

// 2. Typed iterative function
function sum_squares(int $n): int {
    $acc = 0;
    for ($i = 1; $i <= $n; $i++) {
        $acc += $i * $i;
    }
    return $acc;
}
echo "sq=", sum_squares(1000), "\n";

// 3. Typed recursive function
function fib(int $n): int {
    if ($n <= 1) {
        return $n;
    }
    return fib($n - 1) + fib($n - 2);
}
echo "fib=", fib(22), "\n";

// 4. Untyped recursive function
function ufib($n) {
    if ($n <= 1) {
        return $n;
    }
    return ufib($n - 1) + ufib($n - 2);
}
echo "ufib=", ufib(20), "\n";

// 5. Float nested loop (Mandelbrot checksum)
function mandel(int $size): int {
    $sum = 0;
    for ($y = 0; $y < $size; $y++) {
        $ci = 2.0 * $y / $size - 1.0;
        for ($x = 0; $x < $size; $x++) {
            $cr = 2.0 * $x / $size - 1.5;
            $zr = 0.0;
            $zi = 0.0;
            $iter = 0;
            while ($iter < 50 && ($zr * $zr + $zi * $zi) <= 4.0) {
                $tr = $zr * $zr - $zi * $zi + $cr;
                $zi = 2.0 * $zr * $zi + $ci;
                $zr = $tr;
                $iter++;
            }
            $sum += $iter;
        }
    }
    return $sum;
}
echo "mandel=", mandel(60), "\n";

// 6. Bitwise, shifts, modulo, spaceship, pre/post inc/dec
function mix_ops(int $n): int {
    $a = 7;
    for ($i = 1; $i <= $n; $i++) {
        $b = ($a << 2) ^ ($a >> 1);
        $c = ($b & 0xFFFF) | ($i % 13);
        $cmp = ($c <=> $a);
        $a = $c + $cmp;
        ++$a;
        --$a;
    }
    return $a;
}
echo "mix=", mix_ops(500), "\n";

// 7. Int -> float return widening
function widen_ret(int $n): float {
    $s = 0;
    for ($i = 0; $i < $n; $i++) {
        $s += $i;
    }
    return $s;
}
var_dump(widen_ret(100));
"#,
        b"loop=153840872\nsq=333833500\nfib=17711\nufib=6765\nmandel=87580\nmix=31439\nfloat(4950)\n",
        0,
    );
}

#[test]
fn scalar_recursion() {
    super::assert_php(
        r#"<?php
function checked_recursive_fib(int $n): int {
    if ($n < 2) {
        return $n;
    }
    return checked_recursive_fib($n - 1) + checked_recursive_fib($n - 2);
}

function checked_recursive_sum(int $n, int $sum) {
    if ($n <= 0) {
        return $sum;
    }
    return checked_recursive_sum($n - 1, $sum + $n);
}

function checked_recursive_double($n, $value) {
    if ($n <= 0) {
        return $value;
    }
    return checked_recursive_double($n - 1, $value * 2);
}

$fib = 'checked_recursive_fib';
$sum = 'checked_recursive_sum';
$double = 'checked_recursive_double';
for ($i = 0; $i < 24; ++$i) {
    $fib(4);
    $sum(3, 0);
    $double(3, 1);
}
var_dump(checked_recursive_fib(20));
var_dump(checked_recursive_sum(700, 0));
var_dump(checked_recursive_double(65, 1));
"#,
        b"int(6765)\nint(245350)\nfloat(3.6893488147419103E+19)\n",
        0,
    );
}

#[test]
fn sequential_exception_exit() {
    super::assert_php(
        super::shared::INTERPRETER_SEQUENTIAL_EXCEPTION_EXIT,
        b"int(7)\nint(200)\nint(200)\nint(600)\n",
        0,
    );
}

#[test]
fn string_append() {
    super::assert_php(
        r#"<?php
function checked_string_append(string $value, string $suffix, int $number, float $ratio, bool $flag): string {
    $saved = $value;
    $value .= $suffix;
    $value .= $number;
    $value .= $ratio;
    $value .= $flag;
    $value .= $saved;
    return $value;
}

function checked_string_self_append(string $value): string {
    $value .= "\0";
    $value .= $value;
    return $value;
}

$append = 'checked_string_append';
$selfAppend = 'checked_string_self_append';
$value = "A\0\xff";
for ($i = 0; $i < 24; ++$i) {
    $append($value, "B\0", -7, 1.25, true);
    $selfAppend($value);
}
echo bin2hex($append($value, "B\0", -7, 1.25, true)), "\n";
echo bin2hex($append($value, "C\0", 4, NAN, false)), "\n";
echo bin2hex($selfAppend($value)), "\n";
echo bin2hex($value), "\n";
"#,
        r#"4100ff42002d37312e3235314100ff

Warning: unexpected NAN value was coerced to string in /case.php on line 6
4100ff4300344e414e4100ff
4100ff004100ff00
4100ff
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_concat() {
    super::assert_php(
        r#"<?php
function checked_concat_segments(string $prefix, string $suffix, int $number, float $ratio, bool $flag): string {
    $bytes = $prefix . $suffix;
    $bytes = $bytes . $number;
    $bytes = $bytes . $flag;
    return $bytes . $ratio;
}

$build = 'checked_concat_segments';
$prefix = "A\0\xff";
for ($i = 0; $i < 24; ++$i) {
    $build($prefix, "B\0", -7, 2.5, true);
}
echo bin2hex($build($prefix, "B\0", -7, 2.5, true)), "\n";
echo bin2hex($build($prefix, "C\0", 4, NAN, false)), "\n";
echo bin2hex($prefix), "\n";
"#,
        r#"4100ff42002d3731322e35

Warning: unexpected NAN value was coerced to string in /case.php on line 6
4100ff4300344e414e
4100ff
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_helpers_assoc() {
    super::assert_php(
        super::shared::INTERPRETER_STRING_HELPERS_ASSOC,
        r#"loop1: len=8204 pair=cache:199:odd!|item:200:even|base:#199|zero|base
routes: 17040,8240,32240,16080,32080,32320
entries: [svc:0:even=>negative] [svc:10:even=>zero] [svc:39:odd=>positive]
caught_div0: sum=19979 msg=Division by zero

Warning: unexpected NAN value was coerced to string in /case.php on line 50
nan: v=22;v=NAN;v=23;

Deprecated: ord(): Providing a string that is not one byte long is deprecated. Use ord($str[0]) instead in /case.php on line 46
ord_sum: 3301

Warning: Undefined array key "path" in /case.php on line 26

Deprecated: str_starts_with(): Passing null to parameter #1 ($haystack) of type string is deprecated in /case.php on line 29
missing_acc: 10694
"#.as_bytes(),
        0,
    );
}

#[test]
fn string_lifetimes() {
    super::assert_php(
        super::shared::INTERPRETER_STRING_LIFETIMES,
        b"int(98)\narray(5) {\n  [\"a\"]=>\n  string(2) \"\0a\"\n  [\"b\"]=>\n  string(2) \"b\xff\"\n  [\"c\"]=>\n  string(3) \"c\0d\"\n  [\"d\"]=>\n  string(1) \"0\"\n  [\"e\"]=>\n  string(8) \"retained\"\n}\nstring(4) \"0061\"\nstring(4) \"62ff\"\nstring(6) \"630064\"\nstring(1) \"0\"\nstring(8) \"retained\"\nstring(8) \"retained\"\nstring(8) \"Retained\"\nstring(7) \"changed\"\nint(240)\nint(98)\n\nDeprecated: ord(): Providing a string that is not one byte long is deprecated. Use ord($str[0]) instead in /case.php on line 56\nint(116)\n",
        0,
    );
}

#[test]
fn string_properties_switch() {
    super::assert_php(
        r#"<?php

class Scanner {
    public string $buf;
    public int $pos = 0;

    public function __construct(string $buf) {
        $this->buf = $buf;
    }

    // Cold `throw new InvalidArgumentException` guard + string property + strspn/strcspn + default param
    public function scanToken(int $minLen = 1): int {
        if ($minLen < 0) {
            throw new InvalidArgumentException("minLen must be >= 0, got $minLen");
        }
        $ws = strspn($this->buf, " \t\n", $this->pos);
        $this->pos += $ws;
        $tok = strcspn($this->buf, " \t\n", $this->pos);
        if ($tok < $minLen) {
            return -1;
        }
        $this->pos += $tok;
        return $tok;
    }

    // Switch statement (Case) + string property + substr_count
    public function scoreKind(string $kind): int {
        switch ($kind) {
            case 'tag':
                return substr_count($this->buf, '<');
            case 'word':
                return strlen($this->buf);
            case 'bad':
                throw new RuntimeException('bad kind');
            default:
                return 0;
        }
    }
}

function safeScale(int $x, int $factor): int {
    if ($factor === 0) {
        throw new DomainException('zero factor');
    }
    return $x * $factor + 1;
}

function runInlinedCaller(int $n, int $factor): int {
    $sum = 0;
    for ($i = 1; $i <= $n; $i++) {
        $sum += safeScale($i, $factor);
    }
    return $sum;
}

// loop with cold exception branch inside the loop body
function sumPositive(array $xs): int {
    $sum = 0;
    $n = count($xs);
    for ($i = 0; $i < $n; $i++) {
        $v = $xs[$i];
        if ($v < 0) {
            throw new RangeException("negative at $i: $v");
        }
        $sum += $v;
    }
    return $sum;
}

// 1. Warm up Scanner::scanToken (both 0-arg omitted default and 1-arg explicit)
$s = new Scanner("   alpha   beta\tgamma\ndelta   ");
$tot = 0;
for ($i = 0; $i < 60; $i++) {
    $s->pos = 0;
    $tot += $s->scanToken();
    $tot += $s->scanToken(2);
    $tot += $s->scanToken(10);
}
var_dump($tot);

try {
    $s->scanToken(-3);
} catch (InvalidArgumentException $e) {
    var_dump($e->getMessage(), $e->getLine());
}

// 2. Warm up switch + string prop + substr_count
$s2 = new Scanner("<div><p>hello</p><span>world</span></div>");
$score = 0;
for ($i = 0; $i < 60; $i++) {
    $score += $s2->scoreKind('tag') + $s2->scoreKind('word') + $s2->scoreKind('other');
}
var_dump($score);

try {
    $s2->scoreKind('bad');
} catch (RuntimeException $e) {
    var_dump($e->getMessage());
}

$inlinedSum = 0;
for ($i = 0; $i < 20; $i++) {
    $inlinedSum += runInlinedCaller(50, 3);
}
var_dump($inlinedSum);

try {
    runInlinedCaller(50, 0);
} catch (DomainException $e) {
    var_dump($e->getMessage(), $e->getTrace()[0]['function']);
}

// 4. loop with cold throw branch
$good = range(1, 200);
var_dump(sumPositive($good));
$bad = $good;
$bad[150] = -7;
try {
    sumPositive($bad);
} catch (RangeException $e) {
    var_dump($e->getMessage());
}

function spanEdge(string $s, string $m, int $off): int {
    return strspn($s, $m, $off) * 100 + strcspn($s, $m, $off);
}
$acc = 0;
for ($i = 0; $i < 40; $i++) {
    $acc += spanEdge("aaabbbccc", "ab", 0)
        + spanEdge("aaabbbccc", "bc", -6)
        + spanEdge("aaabbbccc", "a", -100)
        + spanEdge("aaabbbccc", "a", 50);
}
var_dump($acc);

function countNeedle(string $h, string $n): int {
    return substr_count($h, $n);
}
$cn = 0;
for ($i = 0; $i < 40; $i++) {
    $cn += countNeedle("ababa", "aba") + countNeedle("aaaaa", "a");
}
var_dump($cn);
try {
    countNeedle("abc", "");
} catch (ValueError $e) {
    var_dump($e->getMessage());
}
"#,
        r#"int(480)
string(27) "minLen must be >= 0, got -3"
int(14)
int(2820)
string(8) "bad kind"
int(77500)
string(11) "zero factor"
string(9) "safeScale"
int(20100)
string(19) "negative at 150: -7"
int(60000)
int(240)
string(55) "substr_count(): Argument #2 ($needle) must not be empty"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_queries() {
    let score_b = 129 + i64::from(binary_comparison(b"BA\0", b"CA\0"));
    let score = 89 + i64::from(binary_comparison(b"0A\0", b"CA\0"));
    super::assert_php(
        r#"<?php
function checked_string_queries(string $value, string $needle): int {
    $size = strlen($value);
    $value .= "A\0";
    $size += strlen($value);
    if ($value === "BA\0" && $value !== "0A\0") {
        $size += 10;
    }
    if (str_contains($value, $needle) && str_ends_with($value, "\0")) {
        $size += 20;
    }
    if (str_starts_with($value, "B")) {
        $size += 30;
    }
    return $size + strcmp($value, "CA\0") + ord($needle);
}
$query = 'checked_string_queries';
for ($i = 0; $i < 24; ++$i) {
    $query("B", "A");
}
var_dump($query("B", "A"), $query("B", "A\0"), $query("0", "A"));
"#,
        format!(r#"
Deprecated: ord(): Providing a string that is not one byte long is deprecated. Use ord($str[0]) instead in /case.php on line 15
int({score_b})
int({score_b})
int({score})
"#).as_bytes(),
        0,
    );
}

#[test]
fn string_ropes() {
    super::assert_php(
        r#"<?php
function checked_rope(string $label, int $number, float $ratio, bool $flag): string {
    $text = (string) $number;
    return "<{$label}|{$text}|{$ratio}|{$flag}>";
}

function rope_loop(int $count): string {
    hrtime(true);
    $out = "";
    for ($i = 0; $i < $count; ++$i) {
        $part = "{$i},{$i};";
        $out .= $part;
    }
    return $out;
}

$rope = 'checked_rope';
for ($i = 0; $i < 24; ++$i) {
    $rope("A\0\xff", -3, 2.5, true);
}
echo bin2hex($rope("A\0\xff", -3, 2.5, true)), "\n";
echo bin2hex($rope("B\0\xff", 3, NAN, false)), "\n";
$built = rope_loop(100);
var_dump(strlen($built), substr($built, 0, 12), substr($built, -12));
"#,
        r#"3c4100ff7c2d337c322e357c313e

Warning: unexpected NAN value was coerced to string in /case.php on line 4
3c4200ff7c337c4e414e7c3e
int(580)
string(12) "0,0;1,1;2,2;"
string(12) "98,98;99,99;"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn strings_assoc() {
    let cmp = 100 * i64::from(binary_comparison(b"hot", b"alpha"));
    super::assert_php(
        super::shared::INTERPRETER_STRINGS_ASSOC,
        format!(
            r#"func_sum=2630
null_score=0
missing_score=0
str_price=20
loop_hits=100
loop_total=150
loop_isset=100
loop_truthy=100
loop_cmp={cmp}
loop_last_path=/api/v2/products.json
loop_count=8
loop_is_array=1
cow_orig=10,cow_copy=90
strcmp=0,-25,25,0,-1,1,0,-1
"#
        )
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_objects_and_methods() {
    super::assert_php(
        super::shared::INTERPRETER_TYPED_OBJECTS_AND_METHODS,
        b"direct=6000\nmethod=6000 acc=6003000\nfloat(9.223372036854776E+18)\ntyped_of=TypeError\nhooked=2046\n",
        0,
    );
}

#[test]
fn whole_foreach() {
    super::assert_php(
        r#"<?php
function checked_foreach_total(array $items) {
    $sum = 0;
    foreach ($items as $index => $value) {
        $sum += $value + $index;
    }
    return $sum;
}

function checked_foreach_snapshot(array $items, array $copy): int {
    $sum = 0;
    foreach ($items as $value) {
        $copy[1] = 99;
        $sum += $value;
    }
    return $sum * 100 + $copy[1];
}

var_dump(checked_foreach_total(range(1, 120)));
$mixed = array_fill(0, 120, 2);
$mixed[110] = 3.5;
var_dump(checked_foreach_total($mixed));
$linked = 7;
$references = array_fill(0, 120, 2);
$references[110] =& $linked;
var_dump(checked_foreach_total($references), $linked);
$original = [1, 2, 3];
var_dump(checked_foreach_snapshot($original, $original), $original[1]);
"#,
        b"int(14400)\nfloat(7381.5)\nint(7385)\nint(7)\nint(699)\nint(2)\n",
        0,
    );
}

#[test]
fn wide_calls() {
    super::assert_php(
        super::shared::INTERPRETER_WIDE_CALLS,
        r#"int(27300)
int(300)
int(54)
int(1)
convert
int(4)
int(301)
strlen(): Argument #1 ($string) must be of type string, array given
int(302)
int(5)
int(8)
array(9) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
  [3]=>
  int(4)
  [4]=>
  int(5)
  [5]=>
  int(6)
  [6]=>
  int(7)
  [7]=>
  string(4) "last"
  [8]=>
  int(9)
}
int(17)
Undefined variable $last 36
int(22)
array(5) {
  [0]=>
  int(309)
  [1]=>
  int(324)
  [2]=>
  int(1)
  [3]=>
  array(1) {
    [0]=>
    array(2) {
      [0]=>
      string(1) "a"
      [1]=>
      int(1)
    }
  }
  [4]=>
  string(6) "abcdef"
}
"#
        .as_bytes(),
        0,
    );
}
