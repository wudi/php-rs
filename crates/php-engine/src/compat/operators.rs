#[test]
fn adjacent_predicate_branch() {
    super::assert_php(
        super::shared::OPERATORS_ADJACENT_PREDICATE_BRANCH,
        r#"int(2562)
exists present
checked present
exists ready
isset ready
checked ready
temporary
different
kept
Undefined variable $undefined
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_empty_element_line() {
    super::assert_php(
        r#"<?php
// an empty array element reports the line of the last non-empty element
$a = [
    1,
    2,
    3,
    ,
    5,
];
"#,
        r#"
Fatal error: Cannot use empty array elements in arrays in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn array_offset_capture() {
    super::assert_php(
        r#"<?php
// slow_index_convert_w: the array is separated before the offset
// conversion, and a warning handler that keeps a reference to it makes the
// write abandon (the "!= 1" refcount check).
set_error_handler(function ($code, $msg) {
    echo "Err: $msg\n";
    $GLOBALS[''] = $GLOBALS['y'];
});
function capture(&$s) {
    $s[100000000000000000000] = 1;
}
capture($y);
var_dump($y);

set_error_handler(function ($code, $msg) {
    echo "Err: $msg\n";
});
function plain(&$s) {
    $s[100000000000000000000] = 1;
}
plain($z);
var_dump($z);

// nested write through a shared array separates first as well
$shared = [];
$copy = $shared;
set_error_handler(function ($code, $msg) use (&$shared) {
    echo "Err: $msg\n";
    $shared[] = 'captured';
});
$shared[1.5] = 'x';
var_dump($shared, $copy);

// a nested dim: the handler's write abandons the whole path
$nested = [];
set_error_handler(function ($code, $msg) use (&$nested) {
    echo "Err: $msg\n";
    $nested[] = 'captured';
});
$nested[1.5][0] = 'x';
var_dump($nested);
restore_error_handler();
$read = [];
set_error_handler(function ($code, $msg) use (&$read) {
    echo "Err: $msg\n";
    $copyRead = $read;
});
$read[1.5][0] = 'x';
var_dump($read);
"#,
        r#"Err: The float 1.0E+20 is not representable as an int, cast occurred
array(0) {
}
Err: The float 1.0E+20 is not representable as an int, cast occurred
array(1) {
  [7766279631452241920]=>
  int(1)
}
Err: Implicit conversion from float 1.5 to int loses precision
array(1) {
  [0]=>
  string(8) "captured"
}
array(0) {
}
Err: Implicit conversion from float 1.5 to int loses precision
array(1) {
  [0]=>
  string(8) "captured"
}
Err: Implicit conversion from float 1.5 to int loses precision
array(1) {
  [1]=>
  array(1) {
    [0]=>
    string(1) "x"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_unpack_const_invalid() {
    super::assert_php(
        r#"<?php
// try_ct_eval_array: a constant unpack of a non-array is a compile error
var_dump([...42]);
"#,
        r#"
Fatal error: Only arrays and Traversables can be unpacked, int given in /case.php on line 3
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn checked_scalar_assign() {
    super::assert_php(
        super::shared::OPERATORS_CHECKED_SCALAR_ASSIGN,
        r#"int(7)
int(-7)
int(0)
int(0)
int(19)
float(1.625)
float(2.125)
float(3.125)
float(3.125)
int(-10)
int(-24)
int(-119)
int(7)
int(20)
float(1.625)
float(2.125)
float(3.125)
float(3.125)
int(-9223372036854775801)
float(-9.223372036854776E+18)
float(-6.456360425798343E+19)
int(0)
int(19)
float(1.625)
float(2.125)
float(3.125)
float(3.125)
float(9.223372036854776E+18)
int(9223372036854775800)
float(6.456360425798343E+19)
int(7)
int(20)
float(1.625)
float(2.125)
float(3.125)
float(3.125)
int(14)
int(0)
int(49)
int(7)
int(20)
float(INF)
float(INF)
float(INF)
float(INF)
int(14)
int(0)
int(49)
int(7)
int(20)
float(NAN)
float(NAN)
float(NAN)
float(NAN)
DivisionByZeroError|Division by zero
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn commutative_operand_order() {
    super::assert_php(
        r#"<?php
// VM COMMUTATIVE: the operands of *.&,|,^,xor,==,=== are swapped at
// compile time when op1's kind sorts before op2's (UNUSED < CONST < TMP <
// VAR < CV), and the "Unsupported operand types" message follows the swap.
class Thing {}
function run($e) {
    try {
        eval("return $e;");
    } catch (Throwable $t) {
        echo $e, ' => ', $t->getMessage(), "\n";
    }
}
$x = new Thing();
$r = STDOUT;
run('[] * $x');
run('$x * []');
run('$r & $x');
run('$x & $r');
run('[] . new Thing()');
run('new Thing() . []');
"#,
        r#"
Warning: Undefined variable $x in /case.php(8) : eval()'d code on line 1
[] * $x => Unsupported operand types: null * array

Warning: Undefined variable $x in /case.php(8) : eval()'d code on line 1
$x * [] => Unsupported operand types: null * array

Warning: Undefined variable $r in /case.php(8) : eval()'d code on line 1

Warning: Undefined variable $x in /case.php(8) : eval()'d code on line 1

Warning: Undefined variable $x in /case.php(8) : eval()'d code on line 1

Warning: Undefined variable $r in /case.php(8) : eval()'d code on line 1

Warning: Array to string conversion in /case.php(8) : eval()'d code on line 1
[] . new Thing() => Object of class Thing could not be converted to string

Warning: Array to string conversion in /case.php(8) : eval()'d code on line 1
new Thing() . [] => Object of class Thing could not be converted to string
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn composed_chain_numeric() {
    super::assert_php(
        r#"<?php
function composed_chain_inner($value, $rate, $offset) {
    $value *= $rate;
    $value += $offset;
    return $value;
}

function composed_chain_outer($value, $rate) {
    return composed_chain_inner($value, $rate, 0.25) - 1;
}

var_dump(composed_chain_outer(2, 1.5));
var_dump(composed_chain_outer(3 & 7, 2));
"#,
        b"float(2.25)\nfloat(5.25)\n",
        0,
    );
}

#[test]
fn composed_numeric_leaf() {
    super::assert_php(
        r#"<?php
function composed_leaf(int $x): int {
    return composed_square($x) + 2;
}

function composed_square(int $x): int {
    return $x * $x;
}

function composed_sub(int $x): int {
    return composed_square($x) - 2;
}

function composed_any($x) {
    return composed_square($x) + 2;
}

var_dump(composed_leaf(3 & 7), composed_leaf(4 & 7));
var_dump(composed_sub(5 & 7), composed_any(3));
"#,
        b"int(11)\nint(18)\nint(23)\nint(11)\n",
        0,
    );
}

#[test]
fn compound_integer_lifetime() {
    super::assert_php(
        super::shared::OPERATORS_COMPOUND_INTEGER_LIFETIME,
        r#"int(0)
int(0)
int(0)
int(1)
int(-1)
int(2)
int(1)
int(0)
int(2)
int(0)
int(-6)
int(9)
int(0)
int(-2)
int(-4)
int(6074001000)
float(9.22337203700025E+18)
int(0)
int(3037000501)
int(3037000499)
float(1.8446744073709552E+19)
float(8.507059173023462E+37)
int(0)
float(9.223372036854776E+18)
int(9223372036854775806)
float(-1.8446744073709552E+19)
float(8.507059173023462E+37)
int(0)
int(-9223372036854775807)
float(-9.223372036854776E+18)
float(3)
float(2.25)
float(0)
float(2.5)
float(0.5)
int(84)
int(1764)
int(0)
int(43)
int(41)
int(324)
int(324)
finally 5121585
caught 5121600
finally 12497485
int(12497485)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn count_return_leaf() {
    super::assert_php(
        r#"<?php
function wrapped_count(array $value): int {
    return count($value);
}

function wrapped_count_any($value) {
    return count($value);
}

var_dump(wrapped_count([1, 2, 3]), wrapped_count_any([4, 5]));
var_dump(wrapped_count_any(1));
"#,
        r#"int(3)
int(2)

Fatal error: Uncaught TypeError: count(): Argument #1 ($value) must be of type Countable|array, int given in /case.php:7
Stack trace:
#0 /case.php(11): wrapped_count_any(1)
#1 {main}
  thrown in /case.php on line 7
"#.as_bytes(),
        255,
    );
}

#[test]
fn final_method_numeric_chain() {
    super::assert_php(
        r#"<?php
final class FinalNumericChain {
    public function sum($a, $b, $c, $d) {
        return $a + $b + $c + $d;
    }
}

$object = new FinalNumericChain();
var_dump($object->sum(1, 2, 3, 4));
var_dump($object->sum(PHP_INT_MAX, 1, 2, 3));
"#,
        b"int(10)\nfloat(9.223372036854776E+18)\n",
        0,
    );
}

#[test]
fn final_method_scalar_leaf() {
    super::assert_php(
        r#"<?php
final class FinalScalarLeaf {
    public function length(string $value): int {
        return strlen($value);
    }

    public function count(array $value): int {
        return count($value);
    }

    public function isString($value): bool {
        return is_string($value);
    }

    public function identity($value) {
        return $value;
    }
}

$object = new FinalScalarLeaf();
var_dump($object->length('hello'));
var_dump($object->count([1, 2, 3]));
var_dump($object->isString('x'), $object->isString(1));
var_dump($object->identity(42));
"#,
        b"int(5)\nint(3)\nbool(true)\nbool(false)\nint(42)\n",
        0,
    );
}

#[test]
fn incdec_string_deprecation() {
    super::assert_php(
        r#"<?php
// `increment_string` (operators.c:2613) warns for every non-numeric
// string, even one that increments cleanly like "abc".
foreach (["abc", "ab-c", "Az", "z", "a9", "", " ", "3.4a", "123abc", " 123abc"] as $s) {
    $x = $s;
    $x++;
    echo "[$s] ";
    var_dump($x);
}

function h(int $no, string $msg): bool {
    echo "handled: $msg\n";
    return true;
}
set_error_handler('h');
$y = "abc";
$y++;
$z = "";
$z++;
var_dump($y, $z);
restore_error_handler();

// decrement has no such deprecation
$w = "abc";
$w--;
var_dump($w);
"#,
        r#"
Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[abc] string(3) "abd"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[ab-c] string(4) "ab-d"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[Az] string(2) "Ba"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[z] string(2) "aa"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[a9] string(2) "b0"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[] string(1) "1"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[ ] string(1) " "

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[3.4a] string(4) "3.4b"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[123abc] string(6) "123abd"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 6
[ 123abc] string(7) " 123abd"
handled: Increment on non-numeric string is deprecated, use str_increment() instead
handled: Increment on non-numeric string is deprecated, use str_increment() instead
string(3) "abd"
string(1) "1"

Deprecated: Decrement on non-numeric string has no effect and is deprecated in /case.php on line 25
string(3) "abc"
"#.as_bytes(),
        0,
    );
}

#[test]
fn int_operand_conversions() {
    super::assert_php(
        r#"<?php
// try_get_long: string operands of the integer operators saturate and
// then report the loss as a float-*string* deprecation (operators.c).
set_error_handler(function ($no, $str) {
    echo "err: $str\n";
});
var_dump("1.5" | 1);
var_dump("1.0E+42" % 7);
var_dump("-1.0E+42" >> 1);
var_dump("1.5" & 3);
var_dump(1.5 << 1);
"#,
        r#"err: Implicit conversion from float-string "1.5" to int loses precision
int(1)
err: Implicit conversion from float-string "1.0E+42" to int loses precision
int(0)
err: Implicit conversion from float-string "-1.0E+42" to int loses precision
int(-4611686018427387904)
err: Implicit conversion from float-string "1.5" to int loses precision
int(1)
err: Implicit conversion from float 1.5 to int loses precision
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn integer_accum_loop() {
    super::assert_php(
        r#"<?php
$sum = 0;
for ($i = 0; $i < 1000; $i++) {
    $sum += $i + 1;
}
var_dump($sum);

$sum = PHP_INT_MAX - 1;
for ($i = 0; $i < 3; $i++) {
    $sum += $i + 1;
}
var_dump($sum, gettype($sum));

$sum = 0;
$alias =& $sum;
for ($i = 0; $i < 3; $i++) {
    $sum += $i + 1;
}
var_dump($sum, $alias);

$sum = 0.0;
for ($i = 0; $i < 3; $i++) {
    $sum += $i + 1;
}
var_dump($sum);
"#,
        b"int(500500)\nfloat(9.223372036854776E+18)\nstring(6) \"double\"\nint(6)\nint(6)\nfloat(6)\n",
        0,
    );
}

#[test]
fn integer_loop_bounds() {
    super::assert_php(
        super::shared::OPERATORS_INTEGER_LOOP_BOUNDS,
        r#"array(2) {
  [0]=>
  int(2356)
  [1]=>
  int(2156474)
}
array(2) {
  [0]=>
  int(-1779)
  [1]=>
  int(1326564)
}
array(2) {
  [0]=>
  int(5)
  [1]=>
  int(0)
}
array(2) {
  [0]=>
  int(-1)
  [1]=>
  int(0)
}
array(2) {
  [0]=>
  int(8)
  [1]=>
  float(-9.223372036854776E+18)
}
array(2) {
  [0]=>
  int(-10)
  [1]=>
  float(9.223372036854776E+18)
}
float(9.22337203685478E+18)
int(2000)
array(2) {
  [0]=>
  float(800)
  [1]=>
  float(319600)
}
int(1)
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn integer_operand_fast_paths() {
    super::assert_php(
        super::shared::OPERATORS_INTEGER_OPERAND_FAST_PATHS,
        b"array(8) {\n  [0]=>\n  float(-9.223372036854776E+18)\n  [1]=>\n  int(-9223372036854775807)\n  [2]=>\n  float(9.223372036854776E+18)\n  [3]=>\n  int(-9223372036854775808)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(9223372036854775807)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-9223372036854775808)\n  [1]=>\n  int(-9223372036854775808)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(-9223372036854775808)\n  [5]=>\n  int(-9223372036854775808)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-9223372036854775807)\n  [1]=>\n  float(-9.223372036854776E+18)\n  [2]=>\n  int(-9223372036854775808)\n  [3]=>\n  int(0)\n  [4]=>\n  int(-9223372036854775807)\n  [5]=>\n  int(-9223372036854775807)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-9223372036854775801)\n  [1]=>\n  float(-9.223372036854776E+18)\n  [2]=>\n  float(-6.456360425798343E+19)\n  [3]=>\n  int(0)\n  [4]=>\n  int(-9223372036854775801)\n  [5]=>\n  int(-9223372036854775801)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\nint(-9223372036854775807)\nint(-9223372036854775807)\nfloat(-9.223372036854776E+18)\nfloat(9.223372036854776E+18)\nfloat(-6.456360425798343E+19)\nfloat(-6.456360425798343E+19)\nint(0)\nint(0)\nint(-9223372036854775801)\nint(-9223372036854775801)\nint(-9223372036854775801)\nint(-9223372036854775801)\nbool(true)\nbool(false)\nbool(true)\nbool(false)\nint(0)\nint(-9223372036854775807)\narray(8) {\n  [0]=>\n  int(9223372036854775806)\n  [1]=>\n  float(9.223372036854776E+18)\n  [2]=>\n  int(-9223372036854775807)\n  [3]=>\n  int(9223372036854775807)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-9223372036854775808)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(9223372036854775807)\n  [1]=>\n  int(9223372036854775807)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(9223372036854775807)\n  [5]=>\n  int(9223372036854775807)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  float(9.223372036854776E+18)\n  [1]=>\n  int(9223372036854775806)\n  [2]=>\n  int(9223372036854775807)\n  [3]=>\n  int(1)\n  [4]=>\n  int(9223372036854775807)\n  [5]=>\n  int(9223372036854775806)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  float(9.223372036854776E+18)\n  [1]=>\n  int(9223372036854775800)\n  [2]=>\n  float(6.456360425798343E+19)\n  [3]=>\n  int(7)\n  [4]=>\n  int(9223372036854775807)\n  [5]=>\n  int(9223372036854775800)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\nfloat(9.223372036854776E+18)\nfloat(9.223372036854776E+18)\nint(9223372036854775806)\nint(-9223372036854775806)\nfloat(6.456360425798343E+19)\nfloat(6.456360425798343E+19)\nint(7)\nint(7)\nint(9223372036854775807)\nint(9223372036854775807)\nint(9223372036854775800)\nint(9223372036854775800)\nbool(false)\nbool(true)\nbool(false)\nbool(true)\nint(7)\nfloat(9.223372036854776E+18)\narray(8) {\n  [0]=>\n  int(-130)\n  [1]=>\n  int(-128)\n  [2]=>\n  int(129)\n  [3]=>\n  int(-129)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(128)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-129)\n  [1]=>\n  int(-129)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(-129)\n  [5]=>\n  int(-129)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-128)\n  [1]=>\n  int(-130)\n  [2]=>\n  int(-129)\n  [3]=>\n  int(1)\n  [4]=>\n  int(-129)\n  [5]=>\n  int(-130)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-122)\n  [1]=>\n  int(-136)\n  [2]=>\n  int(-903)\n  [3]=>\n  int(7)\n  [4]=>\n  int(-129)\n  [5]=>\n  int(-136)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\nint(-128)\nint(-128)\nint(-130)\nint(130)\nint(-903)\nint(-903)\nint(7)\nint(7)\nint(-129)\nint(-129)\nint(-136)\nint(-136)\nbool(true)\nbool(false)\nbool(true)\nbool(false)\nint(7)\nint(-128)\narray(8) {\n  [0]=>\n  int(-2)\n  [1]=>\n  int(0)\n  [2]=>\n  int(1)\n  [3]=>\n  int(-1)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(0)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(-1)\n  [1]=>\n  int(-1)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-1)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(-2)\n  [2]=>\n  int(-1)\n  [3]=>\n  int(1)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-2)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(6)\n  [1]=>\n  int(-8)\n  [2]=>\n  int(-7)\n  [3]=>\n  int(7)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-8)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\nint(0)\nint(0)\nint(-2)\nint(2)\nint(-7)\nint(-7)\nint(7)\nint(7)\nint(-1)\nint(-1)\nint(-8)\nint(-8)\nbool(true)\nbool(false)\nbool(true)\nbool(false)\nint(7)\nint(0)\narray(8) {\n  [0]=>\n  int(-1)\n  [1]=>\n  int(1)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-1)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(0)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(0)\n  [5]=>\n  int(0)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(-1)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(1)\n  [5]=>\n  int(1)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(7)\n  [1]=>\n  int(-7)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(7)\n  [5]=>\n  int(7)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\nint(1)\nint(1)\nint(-1)\nint(1)\nint(0)\nint(0)\nint(0)\nint(0)\nint(7)\nint(7)\nint(7)\nint(7)\nbool(true)\nbool(false)\nbool(true)\nbool(false)\nint(0)\nint(1)\narray(8) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(2)\n  [2]=>\n  int(-1)\n  [3]=>\n  int(1)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-2)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(1)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(1)\n  [5]=>\n  int(1)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(2)\n  [1]=>\n  int(0)\n  [2]=>\n  int(1)\n  [3]=>\n  int(1)\n  [4]=>\n  int(1)\n  [5]=>\n  int(0)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(true)\n}\narray(8) {\n  [0]=>\n  int(8)\n  [1]=>\n  int(-6)\n  [2]=>\n  int(7)\n  [3]=>\n  int(1)\n  [4]=>\n  int(7)\n  [5]=>\n  int(6)\n  [6]=>\n  bool(true)\n  [7]=>\n  bool(true)\n}\nint(2)\nint(2)\nint(0)\nint(0)\nint(7)\nint(7)\nint(1)\nint(1)\nint(7)\nint(7)\nint(6)\nint(6)\nbool(true)\nbool(false)\nbool(true)\nbool(false)\nint(1)\nint(2)\narray(8) {\n  [0]=>\n  int(126)\n  [1]=>\n  int(128)\n  [2]=>\n  int(-127)\n  [3]=>\n  int(127)\n  [4]=>\n  int(-1)\n  [5]=>\n  int(-128)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(127)\n  [1]=>\n  int(127)\n  [2]=>\n  int(0)\n  [3]=>\n  int(0)\n  [4]=>\n  int(127)\n  [5]=>\n  int(127)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(128)\n  [1]=>\n  int(126)\n  [2]=>\n  int(127)\n  [3]=>\n  int(1)\n  [4]=>\n  int(127)\n  [5]=>\n  int(126)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\narray(8) {\n  [0]=>\n  int(134)\n  [1]=>\n  int(120)\n  [2]=>\n  int(889)\n  [3]=>\n  int(7)\n  [4]=>\n  int(127)\n  [5]=>\n  int(120)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\nint(128)\nint(128)\nint(126)\nint(-126)\nint(889)\nint(889)\nint(7)\nint(7)\nint(127)\nint(127)\nint(120)\nint(120)\nbool(false)\nbool(true)\nbool(false)\nbool(true)\nint(7)\nint(128)\narray(8) {\n  [0]=>\n  int(18)\n  [1]=>\n  int(4)\n  [2]=>\n  int(77)\n  [3]=>\n  int(3)\n  [4]=>\n  int(15)\n  [5]=>\n  int(12)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\nint(3)\narray(8) {\n  [0]=>\n  int(19)\n  [1]=>\n  int(5)\n  [2]=>\n  int(84)\n  [3]=>\n  int(4)\n  [4]=>\n  int(15)\n  [5]=>\n  int(11)\n  [6]=>\n  bool(false)\n  [7]=>\n  bool(false)\n}\nstring(1) \"1\"\nstring(2) \"72\"\nstring(1) \"\x06\"\nfloat(2.5)\nfloat(10.5)\nbool(true)\nstring(8) \"negative\"\nbool(true)\nbool(true)\nstring(8) \"negative\"\nstring(7) \"changed\"\nbool(false)\nstring(4) \"zero\"\nbool(true)\nbool(true)\nstring(4) \"zero\"\nstring(7) \"changed\"\nbool(false)\nstring(3) \"two\"\nbool(true)\nbool(true)\nstring(3) \"two\"\nstring(7) \"changed\"\nbool(false)\nstring(3) \"max\"\nbool(true)\nbool(true)\nstring(3) \"max\"\nstring(7) \"changed\"\nbool(false)\n",
        0,
    );
}

#[test]
fn local_chain_numeric() {
    super::assert_php(
        r#"<?php
function local_chain($value, $rate, $offset) {
    $value *= $rate;
    $value += $offset;
    return $value;
}

var_dump(local_chain(2, 3, 4));
var_dump(local_chain(PHP_INT_MAX, 2, 1));

$value = 2;
$alias =& $value;
var_dump(local_chain($alias, 3, 4), $value);
"#,
        b"int(10)\nfloat(1.8446744073709552E+19)\nint(10)\nint(2)\n",
        0,
    );
}

#[test]
fn nan_compare() {
    super::assert_php(
        r#"<?php
// NaN is not comparable: the engine used to recurse on the same pair when the
// other operand was an array.
$nan = fdiv(0, 0);
var_dump($nan == 0);
var_dump($nan == []);
var_dump([] == $nan);
var_dump($nan <=> 0);
var_dump($nan <=> []);
var_dump([] <=> $nan);
var_dump($nan == null);
var_dump($nan == true);
"#,
        b"bool(false)\nbool(false)\nbool(false)\nint(1)\nint(-1)\nint(1)\nbool(false)\nbool(true)\n",
        0,
    );
}

#[test]
fn null_coalesce() {
    super::assert_php(
        r#"<?php $a = null; echo $a ?? "d"; echo PHP_EOL; $x = ["a" => 1]; echo $x["b"] ?? 9; echo PHP_EOL; $y = 0; echo $y ?? "z";"#,
        b"d\n9\n0",
        0,
    );
}

#[test]
fn numeric_chain() {
    super::assert_php(
        r#"<?php
function numeric_chain($a, $b, $c, $d) {
    return $a + $b + $c + $d;
}

var_dump(numeric_chain(1, 2, 3, 4));
var_dump(numeric_chain(PHP_INT_MAX, 1, 2, 3));

$value = 1;
$alias =& $value;
var_dump(numeric_chain($alias, 2, 3, 4), $value);
"#,
        b"int(10)\nfloat(9.223372036854776E+18)\nint(10)\nint(1)\n",
        0,
    );
}

#[test]
fn numeric_string_scanning() {
    super::assert_php(
        super::shared::OPERATORS_NUMERIC_STRING_SCANNING,
        r#"
bool(false)
float(0)
int(-1)
bool(false)
20090b0d0a0c
bool(false)
float(0)
int(-1)
bool(false)
30
bool(true)
float(0)
int(-1)
bool(true)
int(0)
2d302e30
bool(true)
float(-0)
int(-1)
bool(true)
float(0)
20092d2e35
bool(true)
float(-0.5)
int(-1)
bool(false)
float(-0.5)
20312e3520
bool(true)
float(1.5)
int(1)
bool(false)
float(1.5)
2b2e30452d330a
bool(true)
float(0)
int(-1)
bool(true)
float(0)
2e
bool(false)
float(0)
int(-1)
bool(false)
2b2e
bool(false)
float(0)
int(-1)
bool(false)
322e
bool(true)
float(2)
int(1)
bool(false)
float(2)
322e652b33
bool(true)
float(2000)
int(1)
bool(false)
float(2000)
3165
bool(false)
float(1)
int(1)
bool(false)
31652d
bool(false)
float(1)
int(1)
bool(false)
31652b3278
bool(false)
float(100)
int(1)
bool(false)
3031652d3420
bool(true)
float(0.0001)
int(-1)
bool(false)
float(0.0001)
30783130
bool(false)
float(0)
int(-1)
bool(false)
315f303030
bool(false)
float(1)
int(1)
bool(false)
343200
bool(false)
float(42)
int(1)
bool(false)
2b303030303030303030303030303030303030303031
bool(true)
float(1)
int(0)
bool(false)
int(1)
3030303030303030303030303030303030303030303030
bool(true)
float(0)
int(-1)
bool(true)
int(0)
39323233333732303336383534373735383037
bool(true)
float(9.223372036854776E+18)
int(1)
bool(false)
int(9223372036854775807)
39323233333732303336383534373735383038
bool(true)
float(9.223372036854776E+18)
int(1)
bool(false)
float(9.223372036854776E+18)
2d39323233333732303336383534373735383038
bool(true)
float(-9.223372036854776E+18)
int(-1)
bool(false)
int(-9223372036854775808)
2d39323233333732303336383534373735383039
bool(true)
float(-9.223372036854776E+18)
int(-1)
bool(false)
float(-9.223372036854776E+18)
30303039323233333732303336383534373735383038
bool(true)
float(9.223372036854776E+18)
int(1)
bool(false)
float(9.223372036854776E+18)
3138343436373434303733373039353531363136
bool(true)
float(1.8446744073709552E+19)
int(1)
bool(false)
float(1.8446744073709552E+19)
316539393939
bool(true)
float(INF)
int(1)
bool(false)
float(INF)
2d2e35652d39393939
bool(true)
float(-0)
int(-1)
bool(true)
float(0)
A non-numeric value encountered
float(12.25)
A non-numeric value encountered
float(0.009)
A non-numeric value encountered
float(1.2)
A non-numeric value encountered
int(2)
A non-numeric value encountered
float(7000)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pipe_arrow_parenthesized() {
    super::assert_php(
        r#"<?php
// compile_pipe: the arrow function on the right needs parentheses.
42
    |> fn($x) => $x < 42
    |> fn($x) => var_dump($x);
"#,
        r#"
Fatal error: Arrow functions on the right hand side of |> must be parenthesized in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn pipe_in_write_context() {
    super::assert_php(
        r#"<?php
// ensure_writable_variable: a pipe result is a function return value.
list(y|>y) = y;
"#,
        r#"
Fatal error: Can't use function return value in write context in /case.php on line 3
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn pow() {
    super::assert_php(
        r#"<?php echo 2 ** 62, " ", 2 ** 63, " ", (-2) ** 3, " ", 2 ** 64;"#,
        b"4611686018427387904 9.2233720368548E+18 -8 1.844674407371E+19",
        0,
    );
}

#[test]
fn pure_numeric_call() {
    super::assert_php(
        r#"<?php
function square_int(int $x): int {
    return $x * $x;
}
function square_any($x) {
    return $x * $x;
}
function choose_int(int $x): int {
    return $x < 4 ? $x + 1 : $x - 1;
}
function choose_le(int $x): int {
    return $x <= 4 ? $x + 1 : $x - 1;
}
function choose_any($x) {
    return $x <= PHP_INT_MAX ? $x + 1 : $x - 1;
}

var_dump(square_int(11 & 7), square_any(11 & 7), choose_int(11 & 7));
var_dump(choose_le(4), choose_le(5), choose_any(PHP_INT_MAX));
var_dump(square_int(5 + 2), square_int(9 - 2), square_int(3 * 2));

$value = 11;
$alias =& $value;
var_dump(square_int($value & 7), square_any($alias & 7));

var_dump(square_any('11' & '7'));
var_dump(square_any(PHP_INT_MAX + 1));
"#,
        r#"int(9)
int(9)
int(4)
int(5)
int(4)
float(9.223372036854776E+18)
int(49)
int(49)
int(36)
int(9)
int(9)
int(1)
float(8.507059173023462E+37)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn readonly_incdec_previous() {
    super::assert_php(
        r#"<?php
// increment_function's error stays pending, then the readonly write error
// chains it as `previous` (post_incdec_overloaded_property).
class T {
    public readonly object $p;
    public readonly int $i;
    public function __construct() {
        $this->p = new stdClass;
        $this->i = 1;
    }
}
$t = new T;
foreach (['p++', 'p--', 'i++', 'p += 1'] as $expr) {
    try {
        eval('$t->' . $expr . ';');
    } catch (Error $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
        $prev = $e->getPrevious();
        echo 'previous: ', $prev === null ? 'none' : get_class($prev) . ': ' . $prev->getMessage(), "\n";
    }
}
"#,
        r#"Error: Cannot modify readonly property T::$p
previous: TypeError: Cannot increment stdClass
Error: Cannot modify readonly property T::$p
previous: TypeError: Cannot decrement stdClass
Error: Cannot modify readonly property T::$i
previous: none
TypeError: Unsupported operand types: stdClass + int
previous: none
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn reused_binary_inputs() {
    super::assert_php(
        super::shared::OPERATORS_REUSED_BINARY_INPUTS,
        r#"1 1 1 1 1 1 1 2 array(3) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  int(1)
}
-3 1 -1 -3 1 -3 1 -1 -3 1 1 -1 array(3) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
  [2]=>
  int(-1)
}
3 4 0 3 4 0 3 4 3 4 4 0 Division by zero
0 0 0 0 0 0 0 0 Division by zero
2 1 1 2 1 2 1 1 2 1 1 1 array(3) {
  [0]=>
  bool(false)
  [1]=>
  bool(true)
  [2]=>
  int(1)
}
array(4) {
  [0]=>
  array(3) {
    ["s"]=>
    string(3) "abc"
    ["a"]=>
    int(1)
    ["b"]=>
    int(2)
  }
  [1]=>
  array(3) {
    ["s"]=>
    string(3) "XYZ"
    ["b"]=>
    int(2)
    ["a"]=>
    int(1)
  }
  [2]=>
  string(6) "797b7b"
  [3]=>
  bool(true)
}
array(2) {
  ["s"]=>
  string(7) "changed"
  ["a"]=>
  int(1)
}
array(2) {
  ["s"]=>
  string(3) "XYZ"
  ["b"]=>
  int(2)
}
int(2)
int(2)
int(-1)
int(2)
int(2)
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn semantics() {
    super::assert_php(
        r#"<?php
echo 1 + "2", "\n";
echo "3" + 4, "\n";
echo 10 % 3, "\n";
echo "abc" == 0 ? "eq" : "ne", "\n";
echo 0 == "a" ? "eq" : "ne", "\n";
echo 1 <=> 2, " ", 2 <=> 1, " ", 1 <=> 1, "\n";
echo (int) "42abc", "\n";
echo (int) 3.99, "\n";
echo "a" . 1 . 2, "\n";
echo 7 / 2, "\n";
echo -5 % 3, "\n";
echo 5 % -3, "\n";
echo 2 ** -2, "\n";
echo 1_000_000, "\n";
echo 0x1A + 0b101 + 0o17, "\n";
$a = 5; $a += 3; echo $a, "\n";
$a -= 10; echo $a, "\n";
$s = "ab"; $s .= "cd"; echo $s, "\n";
echo PHP_INT_SIZE, "\n";
"#,
        b"3\n7\n1\nne\nne\n-1 1 0\n42\n3\na12\n3.5\n-2\n2\n0.25\n1000000\n46\n8\n-2\nabcd\n8\n",
        0,
    );
}

#[test]
fn short_circuit() {
    super::assert_php(
        r#"<?php $called = 0; function f() { global $called; return true; } $r = false && f(); echo $r ? "t" : "f"; $r2 = true || f(); echo $r2 ? "t" : "f"; echo 1 && 2, "|", 0 || "", "|"; echo (1 and 1) ? "y" : "n";"#,
        b"ft1||y",
        0,
    );
}

#[test]
fn strict_identity_values() {
    super::assert_php(
        super::shared::OPERATORS_STRICT_IDENTITY_VALUES,
        r#"different bool(false)
bool(true)
same bool(true)
bool(false)
same bool(true)
bool(false)
different bool(false)
bool(true)
different bool(false)
bool(true)
same bool(true)
bool(false)
different bool(false)
bool(true)
different bool(false)
bool(true)
same bool(true)
bool(false)
different bool(false)
bool(true)
same bool(true)
bool(false)
different bool(false)
bool(true)
bool(true)
bool(false)
same bool(true)
bool(false)
different bool(false)
bool(true)
same bool(true)
bool(false)
different bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_binary_leaf() {
    super::assert_php(
        r#"<?php
function has_text($haystack, $needle): bool {
    return str_contains($haystack, $needle);
}

function starts_text(string $haystack, string $needle): bool {
    return str_starts_with($haystack, $needle);
}

function ends_text($haystack, $needle): bool {
    return str_ends_with($haystack, $needle);
}

function find_text($haystack, $needle) {
    return strpos($haystack, $needle);
}

function find_last_text($haystack, $needle) {
    return strrpos($haystack, $needle);
}

function lower_text($value) {
    return strtolower($value);
}

function upper_text($value): string {
    return strtoupper($value);
}

function slice_text($value, $offset) {
    return substr($value, $offset);
}

function slice_text_length($value, $offset, $length) {
    return substr($value, $offset, $length);
}

function byte_code($value) {
    return ord($value);
}

var_dump(has_text('hello world', 'world'));
var_dump(has_text('hello world', ''));
var_dump(starts_text('hello world', 'hello'));
var_dump(ends_text('hello world', 'world'));
var_dump(has_text('hello', 'x'));
var_dump(has_text(12, 2));
var_dump(find_text('hello world', 'world'));
var_dump(find_text('hello world', 'x'));
var_dump(find_last_text('hello world world', 'world'));
var_dump(lower_text('Hello WORLD'));
var_dump(upper_text('Hello world'));
var_dump(slice_text('hello world', 6));
var_dump(slice_text_length('hello world', 0, 5));
var_dump(byte_code('A'));
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
int(6)
bool(false)
int(12)
string(11) "hello world"
string(11) "HELLO WORLD"
string(5) "world"
string(5) "hello"
int(65)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_length_leaf() {
    super::assert_php(
        r#"<?php
function inspect_length(string $value): int {
    return strlen($value);
}

function inspect_any($value) {
    return strlen($value);
}

var_dump(inspect_length('hello'), inspect_any('world'));
var_dump(inspect_any(123));
"#,
        b"int(5)\nint(5)\nint(3)\n",
        0,
    );
}

#[test]
fn temporary_slot_lifetimes() {
    super::assert_php(
        super::shared::OPERATORS_TEMPORARY_SLOT_LIFETIMES,
        r#"array(4) {
  [0]=>
  string(3) "2xx"
  [1]=>
  string(4) "3xxx"
  [2]=>
  string(21) "191613108642xxxxxxxxx"
  [3]=>
  string(22) "211815129753xxxxxxxxxx"
}
array(4) {
  [0]=>
  string(3) "2xx"
  [1]=>
  string(4) "3xxx"
  [2]=>
  string(21) "191613108642xxxxxxxxx"
  [3]=>
  string(22) "211815129753xxxxxxxxxx"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ternary_associativity() {
    super::assert_php(
        r#"<?php
// compile_conditional: a nested ternary on the left needs parentheses
1 ? 2 : 3 ? 4 : 5;
"#,
        r#"
Fatal error: Unparenthesized `a ? b : c ? d : e` is not supported. Use either `(a ? b : c) ? d : e` or `a ? b : (c ? d : e)` in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn ternary_associativity_mixed() {
    super::assert_php(
        r#"<?php
// `1 ? 2 : 3 ?: 4` is the third message; `1 ?: 2 ?: 3` is legal
1 ? 2 : 3 ?: 4;
"#,
        r#"
Fatal error: Unparenthesized `a ? b : c ?: d` is not supported. Use either `(a ? b : c) ?: d` or `a ? b : (c ?: d)` in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn ternary_associativity_shorthand() {
    super::assert_php(
        r#"<?php
// the shorthand spellings get their own message; `a ?: b ?: c` is allowed
1 ?: 2 ? 3 : 4;
"#,
        r#"
Fatal error: Unparenthesized `a ?: b ? c : d` is not supported. Use either `(a ?: b) ? c : d` or `a ?: (b ? c : d)` in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn type_predicate_leaf() {
    super::assert_php(
        r#"<?php
function wrapped_string($value): bool {
    return is_string($value);
}

function wrapped_int($value): bool {
    return is_int($value);
}

function wrapped_array($value): bool {
    return is_array($value);
}

var_dump(wrapped_string('x'), wrapped_string(1));
var_dump(wrapped_int(1), wrapped_int(1.5));
var_dump(wrapped_array([]), wrapped_array(null));
"#,
        b"bool(true)\nbool(false)\nbool(true)\nbool(false)\nbool(true)\nbool(false)\n",
        0,
    );
}

#[test]
fn unary_numeric_leaf() {
    super::assert_php(
        r#"<?php
function square_int(int $x): int {
    return $x * $x;
}
function square_any($x) {
    return $x * $x;
}
function double_any($x) {
    return $x + $x;
}

var_dump(square_int(12), square_any(12), double_any(12));
var_dump(square_any(2.5), square_any('3'), square_any(true));

$value = 7;
$alias =& $value;
var_dump(square_int($value), $alias);
var_dump(square_any(PHP_INT_MAX));
"#,
        b"int(144)\nint(144)\nint(24)\nfloat(6.25)\nint(9)\nint(1)\nint(49)\nint(7)\nfloat(8.507059173023462E+37)\n",
        0,
    );
}
