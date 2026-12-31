#[test]
fn adjacent_call_sends() {
    super::assert_php(
        super::shared::FUNCTIONS_ADJACENT_CALL_SENDS,
        r#"Undefined variable $second
nested handler
array(2) {
  [0]=>
  string(5) "first"
  [1]=>
  string(7) "defined"
}
array(2) {
  [0]=>
  string(5) "first"
  [1]=>
  NULL
}
array(2) {
  [0]=>
  string(5) "first"
  [1]=>
  string(7) "defined"
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(5) "first"
    [1]=>
    string(14) "second updated"
  }
  [1]=>
  string(14) "second updated"
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(5) "again"
    [1]=>
    string(12) "last updated"
  }
  [1]=>
  string(12) "last updated"
}
array(5) {
  [0]=>
  int(160)
  [1]=>
  int(159)
  [2]=>
  int(10)
  [3]=>
  int(20)
  [4]=>
  int(159)
}
array(5) {
  [0]=>
  int(161)
  [1]=>
  int(160)
  [2]=>
  int(11)
  [3]=>
  int(20)
  [4]=>
  int(160)
}
int(11)
read tail
missing argument
array(5) {
  [0]=>
  int(163)
  [1]=>
  int(162)
  [2]=>
  int(11)
  [3]=>
  int(21)
  [4]=>
  int(162)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn arg_read_context_append() {
    super::assert_php(
        r#"<?php
// compile_args: a variable argument to a by-value parameter is read.
function test($var) { }
test($arr[]);
"#,
        b"\nFatal error: Cannot use [] for reading in /case.php on line 4\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn argument_storage() {
    super::assert_php(
        super::shared::FUNCTIONS_ARGUMENT_STORAGE,
        r#"int(1)
array(1) {
  [0]=>
  int(1)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  string(7) "default"
  [2]=>
  NULL
}
int(3)
array(3) {
  [0]=>
  int(1)
  [1]=>
  string(7) "default"
  [2]=>
  int(3)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  string(7) "default"
  [2]=>
  int(3)
}
int(5)
array(5) {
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
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
int(12)
int(12)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  ["named"]=>
  int(3)
}
array(3) {
  [0]=>
  int(2)
  [1]=>
  int(9)
  [2]=>
  array(0) {
  }
}
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(12)
  [2]=>
  array(1) {
    [0]=>
    int(3)
  }
}
array(3) {
  [0]=>
  int(4)
  [1]=>
  int(9)
  [2]=>
  array(1) {
    [0]=>
    int(4)
  }
}
array(2) {
  [0]=>
  int(5)
  [1]=>
  int(11)
}
consume temporary
destroy temporary
done
change(): Argument #2 ($by) must be of type int, string given, called in /case.php on line 40
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_predicate_edges() {
    super::assert_php(
        super::shared::FUNCTIONS_ARRAY_PREDICATE_EDGES,
        r#"after
finally
bool(true)
bool(true)
bool(false)
bool(true)
after
finally
bool(true)
bool(true)
bool(false)
bool(true)
fallback ArrayObject
fallback ArrayObject
fallback ArrayObject
after
fallback ArrayObject
finally
bool(true)
bool(true)
bool(false)
bool(true)
fallback bool
fallback bool
fallback bool
after
fallback bool
finally
bool(false)
bool(false)
bool(true)
bool(false)
after
finally
bool(true)
bool(true)
bool(false)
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
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
override
arg
arg
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
wrongResult(): Return value must be of type int, true returned
wrongInput(): Argument #1 ($a) must be of type string, array given, called in /case.php on line 41
Cannot access offset of type array on array
wrongResult(): Return value must be of type int, true returned
wrongInput(): Argument #1 ($a) must be of type string, array given, called in /case.php on line 41
Cannot access offset of type array on array
bool(true)
bool(true)
bool(true)
8192 Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
8192 Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
bool(false)
bool(false)
8192 Implicit conversion from float 2.25 to int loses precision
8192 Implicit conversion from float 2.25 to int loses precision
bool(true)
bool(true)
bool(false)
bool(false)
2 resource converted to its own ID
2 resource converted to its own ID
bool(false)
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn arrow_fns() {
    super::assert_php(
        r#"<?php
$base = 100;
$add = fn($x) => fn($y) => $x + $y + $base;
echo $add(1)(2), "\n";
$nums = [1, 2, 3];
$squared = array_map(fn($n) => $n * $n, $nums);
print_r($squared);
"#,
        b"103\nArray\n(\n    [0] => 1\n    [1] => 4\n    [2] => 9\n)\n",
        0,
    );
}

#[test]
fn assert_function_import() {
    super::assert_php(
        r#"<?php
namespace ImportedAssertion {
    use function assert;
    use function assert as check;

    foreach ([static fn () => assert(false), static fn () => check(false)] as $call) {
        try {
            $call();
        } catch (\AssertionError $error) {
            echo $error->getMessage(), "\n";
        }
    }
}

namespace FallbackAssertion {
    try {
        assert(false);
    } catch (\AssertionError $error) {
        echo $error->getMessage(), "\n";
    }
}
"#,
        b"assert(false)\nassert(false)\nassert(false)\n",
        0,
    );
}

#[test]
fn assert_named_args() {
    super::assert_php(
        r#"<?php
assert(assertion: true);
try {
    assert(assertion: false);
} catch (AssertionError $e) {
    echo $e->getMessage(), "\n";
}

assert(assertion: true, description: "Description");
try {
    assert(assertion: false, description: "Description");
} catch (AssertionError $e) {
    echo $e->getMessage(), "\n";
}

try {
    assert(description: "Description");
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        b"assert(assertion: false)\nDescription\nNamed parameter $description overwrites previous argument\n",
        0,
    );
}

#[test]
fn assert_redeclaration_forbidden() {
    super::assert_php(
        r#"<?php
// compile_func_decl_ex rejects any free function named assert
if (true) {
    function assert() {}
}
"#,
        r#"
Fatal error: Defining a custom assert() function is not allowed, as the function has special semantics in /case.php on line 4
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn big() {
    super::assert_php(
        r#"<?php
// fib iterative
function fib($n) {
    $a = 0; $b = 1;
    for ($i = 0; $i < $n; $i++) {
        $t = $a + $b; $a = $b; $b = $t;
    }
    return $a;
}
echo fib(30), "\n";

// fizzbuzz
for ($i = 1; $i <= 20; $i++) {
    if ($i % 15 == 0) echo "FizzBuzz";
    elseif ($i % 3 == 0) echo "Fizz";
    elseif ($i % 5 == 0) echo "Buzz";
    else echo $i;
    echo "\n";
}

// string building
$out = "";
$s = "hello";
$len = 0;
for ($i = 0; $i < 5; $i++) { $len++; }
echo "len=$len\n";

// associative array
$ages = ["alice" => 30, "bob" => 25];
$ages["carol"] = 35;
echo $ages["alice"] + $ages["carol"], "\n";

// ternary chains
$n = 7;
echo $n > 5 ? "big" : ($n > 3 ? "mid" : "small"), "\n";

// nested arrays + null coalescing would come later
$m = [[1, 2], [3, 4]];
echo $m[1][0], "\n";
"#,
        b"832040\n1\n2\nFizz\n4\nBuzz\nFizz\n7\n8\nFizz\nBuzz\n11\nFizz\n13\n14\nFizzBuzz\n16\n17\nFizz\n19\nBuzz\nlen=5\n65\nbig\n3\n",
        0,
    );
}

#[test]
fn binary_numeric_leaf() {
    super::assert_php(
        r#"<?php
function leaf_add($a, $b) { return $a + $b; }
function leaf_sub($a, $b) { return $a - $b; }
function leaf_mul($a, $b) { return $a * $b; }
function leaf_local($a, $b) { $sum = $a; $sum += $b; return $sum; }
function leaf_second_slot($a, $b) { $b = $a; $b += $b; return $b; }
function leaf_typed(int $a, int $b): int { return $a + $b; }

$ref = 7;
$out = [
    leaf_add(2, 3),
    leaf_sub(9, 4),
    leaf_mul(6, 7),
    leaf_local(8, 9),
    leaf_second_slot(2, 3),
    leaf_add(1.5, 2.25),
    leaf_add('2', 3),
    leaf_add(PHP_INT_MAX, 1),
    leaf_typed(4, 5),
];
$out[] = leaf_add($ref, 2);
var_export($out);
"#,
        r#"array (
  0 => 5,
  1 => 5,
  2 => 42,
  3 => 17,
  4 => 4,
  5 => 3.75,
  6 => 5,
  7 => 9.223372036854776E+18,
  8 => 9,
  9 => 9,
)"#
        .as_bytes(),
        0,
    );
}

#[test]
fn borrowed_string_queries() {
    super::assert_php(
        super::shared::FUNCTIONS_BORROWED_STRING_QUERIES,
        r#"int(0)
int(4)
int(7)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
int(3)
bool(true)
int(1)
strpos(): Argument #3 ($offset) must be contained in argument #1 ($haystack)
strpos(): Argument #3 ($offset) must be contained in argument #1 ($haystack)
str_contains(): Argument #2 ($needle) must be of type string, array given
int(4)
int(3)
int(2)
int(4)
int(0)
int(0)
int(0)
int(5)
int(0)
int(2)
int(3)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtin_argument_reentry() {
    super::assert_php(
        super::shared::FUNCTIONS_BUILTIN_ARGUMENT_REENTRY,
        r#"left
array(2) {
  ["left"]=>
  &int(11)
  ["right"]=>
  int(2)
}
right
array(2) {
  ["left"]=>
  int(11)
  ["right"]=>
  &int(12)
}
array(2) {
  ["left"]=>
  int(11)
  ["right"]=>
  int(12)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtin_zpp_fastpath() {
    super::assert_php(
        r#"<?php
// Builtin ZPP fast path: arguments that already have the declared type must
// skip coercion, and the ones that do not must still be coerced or rejected
// exactly like PHP's parse_parameters.
var_dump(strlen("abc"), strlen(123), strlen(1.0), strlen(true), strlen(null));
var_dump(str_repeat("ab", 2), str_repeat("ab", "3"));
var_dump(str_contains("abc", "b"), str_contains("abc", 1));

// callable, object and array declarations still go through the full check
try {
    array_map("not_a_function", [1]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(array_map("strlen", ["a", "bb"]));

// class-typed and mixed params
var_dump(in_array(1, ["1"], false), in_array(1, ["1"], true));
try {
    str_repeat([], 2);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// by-ref params are never coerced here
$n = "5";
var_dump(intval($n), $n);
$arr = [3, 1, 2];
sort($arr);
var_dump($arr);

// named arguments and defaults still fill in
var_dump(str_pad("x", length: 3));
"#,
        r#"
Deprecated: strlen(): Passing null to parameter #1 ($string) of type string is deprecated in /case.php on line 5
int(3)
int(3)
int(1)
int(1)
int(0)
string(4) "abab"
string(6) "ababab"
bool(true)
bool(false)
array_map(): Argument #1 ($callback) must be a valid callback or null, function "not_a_function" not found or invalid function name
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
bool(true)
bool(false)
str_repeat(): Argument #1 ($string) must be of type string, array given
int(5)
string(1) "5"
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
string(3) "x  "
"#.as_bytes(),
        0,
    );
}

#[test]
fn by_ref_call_results() {
    super::assert_php(
        r#"<?php
// A value-returning call is an IS_VAR: reaching a by-ref parameter takes
// SEND_VAR_NO_REF's Notice and the call proceeds on a wrapped temporary.
function give() {
    return [1, 2];
}
var_dump(array_pop(give()));
function giveStr() {
    return 'v';
}
function takesRef(&$x) {
    var_dump($x);
    $x = 'changed';
}
takesRef(giveStr());

// A by-ref return is a real reference and propagates.
function &getRef() {
    static $v = [10];
    return $v;
}
function setFirst(&$slot) {
    $slot = 99;
}
setFirst(getRef()[0]);
var_dump(getRef());

// A special-compiled call leaves a TMP: SEND_VAL_EX raises instead.
try {
    str_replace('a', 'b', 'c', strlen('d'));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    str_replace('a', 'b', 'c', trim(' x '));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// String offsets cannot become references.
function want_ref(&$x) {
    $x = 'z';
}
$s = 'abc';
try {
    want_ref($s[0]);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $r = &$s[0];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// A callback argument that throws while resolving does not chain a TypeError.
spl_autoload_register(function ($class) {
    throw new Exception("Failed");
});
try {
    array_map('A::b', []);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"
Notice: Only variables should be passed by reference in /case.php on line 7
int(2)

Notice: Only variables should be passed by reference in /case.php on line 15
string(1) "v"
array(1) {
  [0]=>
  int(99)
}
str_replace(): Argument #4 ($count) could not be passed by reference
str_replace(): Argument #4 ($count) could not be passed by reference
Cannot create references to/from string offsets
Cannot create references to/from string offsets
Failed
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn cached_nested_call() {
    super::assert_php(
        super::shared::FUNCTIONS_CACHED_NESTED_CALL,
        r#"array(3) {
  [0]=>
  string(8) "receiver"
  [1]=>
  int(0)
  [2]=>
  int(2)
}
array(3) {
  [0]=>
  string(8) "receiver"
  [1]=>
  int(1)
  [2]=>
  int(2)
}
input
array(3) {
  [0]=>
  string(8) "receiver"
  [1]=>
  int(3)
  [2]=>
  int(2)
}
array(3) {
  [0]=>
  string(8) "receiver"
  [1]=>
  int(4)
  [2]=>
  int(2)
}
Using $this when not in object context
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn call_lowering_matrix() {
    super::assert_php(
        super::shared::FUNCTIONS_CALL_LOWERING_MATRIX,
        r#"widen
float(4)
strict
TypeError wrong_literal(): Return value must be of type int, string returned
fallthrough
TypeError fallthrough(): Return value must be of type mixed, none returned
finally
string(8) "replaced"
TypeError return_after_finally(): Return value must be of type int, string returned
override
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
temporary
release
int(1)
reference
int(2)
cast
Error by_reference(): Argument #1 ($n) could not be passed by reference
string
int(12)
array
TypeError Unsupported operand types: array - int
reflection
string(5) "float"
closure
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn class_constant_defaults() {
    super::assert_php(
        super::shared::FUNCTIONS_CLASS_CONSTANT_DEFAULTS,
        r#"int(3)
int(4)
int(0)
array(0) {
}
int(7)
int(4)
int(1)
array(1) {
  [0]=>
  int(7)
}
int(3)
int(10)
int(2)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(10)
}
int(1)
int(2)
int(2)
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
int(12)
Constant InitialValues::OLD is deprecated, old default
string(3) "old"
Cannot access private constant parent::SECRET
int(2)
NULL
int(3)
int(17)
int(11)
int(3)
int(4)
int(0)
array(0) {
}
int(7)
int(4)
int(1)
array(1) {
  [0]=>
  int(7)
}
int(3)
int(10)
int(2)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(10)
}
int(1)
int(2)
int(2)
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
int(12)
string(3) "old"
Cannot access private constant parent::SECRET
int(2)
NULL
int(3)
int(17)
int(11)
int(3)
int(4)
int(0)
array(0) {
}
int(7)
int(4)
int(1)
array(1) {
  [0]=>
  int(7)
}
int(3)
int(10)
int(2)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(10)
}
int(1)
int(2)
int(2)
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
int(12)
string(3) "old"
Cannot access private constant parent::SECRET
int(2)
NULL
int(3)
int(17)
int(11)
caught Constant InterruptedDefault::OLD is deprecated
notice Constant InterruptedDefault::OLD is deprecated
notice Constant InterruptedDefault::ITEMS is deprecated
array(2) {
  [0]=>
  int(8)
  [1]=>
  int(34)
}
notice Constant InterruptedDefault::ITEMS is deprecated
array(2) {
  [0]=>
  int(8)
  [1]=>
  int(34)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closure_literal_guards() {
    super::assert_php(
        super::shared::FUNCTIONS_CLOSURE_LITERAL_GUARDS,
        r#"int(1)
int(1)
int(1)
int(1)
int(1)
int(2)
int(2)
int(2)
int(2)
int(2)
int(3)
int(3)
int(3)
int(3)
int(3)
float(4)
float(4)
float(4)
float(4)
float(4)
TypeError
TypeError
TypeError
TypeError
TypeError
int(7)
int(7)
int(7)
int(7)
int(7)
int(9)
int(9)
int(9)
int(9)
int(9)
call missing
int(10)
call missing
int(10)
call missing
int(10)
call missing
int(10)
call missing
int(10)
int(7)
int(7)
int(7)
int(7)
int(7)
ArgumentCountError
ArgumentCountError
ArgumentCountError
ArgumentCountError
ArgumentCountError
int(1)
int(2)
int(3)
int(4)
int(5)
12288
int(1)
int(1)
int(1)
int(1)
int(1)
int(7)
int(7)
int(7)
int(7)
int(7)
drop bound
NULL
drop temp0
int(9)
drop temp1
int(9)
drop temp2
int(9)
1 1
1 1
1 1
int(7)
int(7)
int(7)
int(7)
int(7)
drop capture
released
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closures() {
    super::assert_php(
        super::shared::FUNCTIONS_CLOSURES,
        b"8\n10\n1,2,3\nArray\n(\n    [0] => 2\n    [1] => 4\n    [2] => 6\n)\n",
        0,
    );
}

#[test]
fn constant_return_calls() {
    super::assert_php(
        super::shared::FUNCTIONS_CONSTANT_RETURN_CALLS,
        r#"string(4) "base"
string(6) "result"
string(4) "base"
string(6) "result"
string(8) "override"
string(6) "result"
string(4) "base"
string(6) "result"
string(8) "override"
string(6) "result"
drop __destruct>temporaryReceiver
string(4) "base"
drop __destruct
int(3)
int(3)
float(1)
string(6) "result"
string(6) "result"
Only variable references should be returned by reference
int(2)
bool(false)
bool(false)
bool(false)
string(6) "result"
string(6) "result"
string(6) "result"
int(7)
int(7)
int(7)
drop 0
drop 1
string(5) "value"
drop 4
drop 7
int(7)
drop 2
caught stop
drop 3
string(5) "value"
drop 6
drop 9
int(7)
drop __destruct
drop __destruct
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn count_opcode() {
    super::assert_php(
        super::shared::FUNCTIONS_COUNT_OPCODE,
        r#"int(2)
int(2)
int(0)
int(4)
int(2)
int(2)
object(Counter)#1 (0) refcount(3){
}
count
object(Counter)#2 (0) refcount(3){
}
count
destroy
int(3)
int(3)
object(Counter)#1 (0) refcount(3){
}
count
int(3)
object(Counter)#1 (0) refcount(3){
}
count
int(3)
sizeof(): Argument #1 ($value) must be of type Countable|array, null given
sizeof(): Argument #1 ($value) must be of type Countable|array, false given
sizeof(): Argument #1 ($value) must be of type Countable|array, int given
sizeof(): Argument #1 ($value) must be of type Countable|array, string given
sizeof(): Argument #1 ($value) must be of type Countable|array, stdClass given
Undefined variable $undefined @ 31
TypeError: count(): Argument #1 ($value) must be of type Countable|array, null given
Exception: Undefined variable $undefined
string(6) "shadow"
int(0)
int(0)
destroy
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declare_encoding_nested() {
    super::assert_php(
        r#"<?php
// the grammar action warns for a nested declare(encoding=...) too, and the
// compile-time first-statement check then rejects it
function foo() {
    declare(encoding="UTF-8");
}
"#,
        r#"
Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 5

Fatal error: Encoding declaration pragma must be the very first statement in the script in /case.php on line 5
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn default_params() {
    super::assert_php(super::shared::FUNCTIONS_DEFAULT_PARAMS, b"11x\n3x\n33", 0);
}

#[test]
fn dynamic_call_cache() {
    super::assert_php(
        super::shared::FUNCTIONS_DYNAMIC_CALL_CACHE,
        r#"int(-2383600)
int(400)
int(13)
int(-9)
int(-9)
int(13)
int(-9)
int(-9)
int(13)
int(-9)
int(-9)
array(2) {
  [0]=>
  array(1) {
    [0]=>
    int(0)
  }
  [1]=>
  int(9)
}
array(1) {
  [0]=>
  int(0)
}
0
array(2) {
  [0]=>
  array(1) {
    [0]=>
    int(1)
  }
  [1]=>
  int(10)
}
array(1) {
  [0]=>
  int(1)
}
1
array(2) {
  [0]=>
  array(1) {
    [0]=>
    int(2)
  }
  [1]=>
  int(11)
}
array(1) {
  [0]=>
  int(2)
}
2
int(11)
int(9)
int(11)
int(9)
int(11)
int(9)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn eval_static_reference() {
    super::assert_php(
        r#"<?php
function replace(&$value) {
    $value = 'changed';
}

$value = 'original';
replace($alias =& $value);
echo $value, "\n";

function evalStatic() {
    eval('static $value = array(1, 2, 3);');
    var_dump($value);
}
evalStatic();
"#,
        b"changed\narray(3) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(2)\n  [2]=>\n  int(3)\n}\n",
        0,
    );
}

#[test]
fn forward_argument_guards() {
    super::assert_php(
        super::shared::FUNCTIONS_FORWARD_ARGUMENT_GUARDS,
        r#"bool(false)
bool(false)
bool(true)
bool(true)
NULL
NULL
int(0)
int(0)
int(-5)
int(-5)
float(1.25)
float(1.25)
string(2) "ok"
string(2) "ok"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
object(stdClass)#1 (0) {
}
object(stdClass)#1 (0) {
}
[[4,5],[5,5],[4,5,6]]
float(3)
float(4)
int(0)
string(5) "child"
int(0)
int(0)
cleanup 0
evaluated 0
int(0)
int(0)
int(44)
rejectResult(): Return value must be of type int, string returned
TypeError
rejectResult(): Return value must be of type int, float returned
TypeError
ArgumentCountError
[[4,5],[5,5],[4,5,6]]
float(3)
float(4)
int(1)
string(5) "child"
int(1)
int(1)
cleanup 1
evaluated 1
int(1)
int(1)
int(44)
rejectResult(): Return value must be of type int, string returned
TypeError
rejectResult(): Return value must be of type int, float returned
TypeError
ArgumentCountError
[[4,5],[5,5],[4,5,6]]
float(3)
float(4)
int(2)
string(5) "child"
int(2)
int(2)
cleanup 2
evaluated 2
int(2)
int(2)
int(44)
rejectResult(): Return value must be of type int, string returned
TypeError
rejectResult(): Return value must be of type int, float returned
TypeError
ArgumentCountError
[[4,5],[5,5],[4,5,6]]
float(3)
float(4)
int(3)
string(5) "child"
int(3)
int(3)
cleanup 3
evaluated 3
int(3)
int(3)
int(44)
rejectResult(): Return value must be of type int, string returned
TypeError
rejectResult(): Return value must be of type int, float returned
TypeError
ArgumentCountError
[[10],[10],[10],[10]]
Undefined variable $undefined
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn forward_conversion_edges() {
    super::assert_php(
        super::shared::FUNCTIONS_FORWARD_CONVERSION_EDGES,
        r#"int(7)
int(7)
int(7)
int(7)
strict result
strict input
int(7)
float(7)
int(-9)
int(-9)
int(-9)
int(-9)
strict result
strict input
int(-9)
float(-9)
int(-9223372036854775808)
int(-9223372036854775808)
int(-9223372036854775808)
int(-9223372036854775808)
strict result
strict input
int(-9223372036854775808)
float(-9.223372036854776E+18)
int(9223372036854775807)
int(9223372036854775807)
int(9223372036854775807)
int(9223372036854775807)
strict result
strict input
int(9223372036854775807)
float(9.223372036854776E+18)
float(0)
int(0)
float(0)
int(0)
float(-1)
int(-1)
float(-1)
int(-1)
float(9007199254740992)
int(9007199254740993)
float(9007199254740992)
int(9007199254740992)
float(-9.223372036854776E+18)
int(-9223372036854775808)
float(-9.223372036854776E+18)
int(-9223372036854775808)
float(9.223372036854776E+18)
int(9223372036854775807)
float(9.223372036854776E+18)
narrow
NULL
string(6) "strlen"
int(11)
int(10)
int(10)
int(7)
int(7)
int(0)
int(0)
int(12)
int(12)
input error
result error
input error
result error
input error
result error
int(-9223372036854775808)
int(-9223372036854775808)
input error
result error
input error
result error
int(42)
int(42)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn forward_weak_transitions() {
    super::assert_php(
        super::shared::FUNCTIONS_FORWARD_WEAK_TRANSITIONS,
        r#"int(7)
float(7)
int(7)
float(7)
int(7)
float(7)
int(7)
float(7)
int(7)
float(7)
int(7)
float(7)
int(8)
float(8)
int(8)
float(8)
int(8)
float(8)
8192 Implicit conversion from float 1.5 to int loses precision echoInt
int(1)
8192 Implicit conversion from float 1.5 to int loses precision echoFloat
float(1)
8192 Implicit conversion from float 1.5 to int loses precision resultInt
int(1)
float(1.5)
8192 Implicit conversion from float 1.5 to int loses precision echoInt
int(1)
8192 Implicit conversion from float 1.5 to int loses precision echoFloat
float(1)
int(2)
float(2)
int(2)
float(2)
int(2)
float(2)
8192 Implicit conversion from float-string "9.6" to int loses precision echoInt
int(9)
8192 Implicit conversion from float-string "9.6" to int loses precision echoFloat
float(9)
8192 Implicit conversion from float-string "9.6" to int loses precision resultInt
int(9)
float(9.6)
8192 Implicit conversion from float-string "9.6" to int loses precision echoInt
int(9)
8192 Implicit conversion from float-string "9.6" to int loses precision echoFloat
float(9)
int(9223372036854775807)
float(9.223372036854776E+18)
int(9223372036854775807)
float(9.223372036854776E+18)
int(9223372036854775807)
float(9.223372036854776E+18)
int(-9223372036854775808)
float(-9.223372036854776E+18)
int(-9223372036854775808)
float(-9.223372036854776E+18)
int(-9223372036854775808)
float(-9.223372036854776E+18)
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
int(4)
float(4)
int(4)
float(4)
int(4)
float(4)
int(0)
float(0)
int(0)
float(0)
int(0)
float(0)
TypeError
TypeError
TypeError
TypeError
TypeError
TypeError
int(0)
float(0)
int(0)
float(0)
int(0)
float(0)
int(-1)
float(-1)
int(-1)
float(-1)
int(-1)
float(-1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn frame_local_reuse() {
    super::assert_php(
        super::shared::FUNCTIONS_FRAME_LOCAL_REUSE,
        r#"[1,-1,[1,[1,"pause"]],[-1,[-1,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[8,-8,[8,[8,"pause"]],[-8,[-8,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[64,-64,[64,[64,"pause"]],[-64,[-64,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[499,-499,[499,[499,"pause"]],[-499,[-499,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[506,-506,[506,[506,"pause"]],[-506,[-506,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[510,-510,[510,[510,"pause"]],[-510,[-510,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[511,-511,[511,[511,"pause"]],[-511,[-511,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[512,-512,[512,[512,"pause"]],[-512,[-512,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[513,-513,[513,[513,"pause"]],[-513,[-513,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
[520,-520,[520,[520,"pause"]],[-520,[-520,"pause"]],[null,[5]],null,[9,[9,"write",17]],[null,[3]]]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn frame_location_reentry() {
    super::assert_php(
        super::shared::FUNCTIONS_FRAME_LOCATION_REENTRY,
        r#"string(16) "prefixArrayArray"
array(2) {
  [1]=>
  int(7)
  ["missing"]=>
  int(5)
}
int(1)
array(0) {
}
array(5) {
  [0]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(26) "Array to string conversion"
    [2]=>
    int(32)
  }
  [1]=>
  array(3) {
    [0]=>
    int(8192)
    [1]=>
    string(57) "Implicit conversion from float 1.5 to int loses precision"
    [2]=>
    int(32)
  }
  [2]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(29) "Undefined array key "missing""
    [2]=>
    int(32)
  }
  [3]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(29) "Undefined variable $undefined"
    [2]=>
    int(32)
  }
  [4]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(26) "Array to string conversion"
    [2]=>
    int(32)
  }
}
string(16) "prefixArrayArray"
array(2) {
  [1]=>
  int(9)
  ["missing"]=>
  int(5)
}
int(1)
array(1) {
  [0]=>
  string(5) "extra"
}
array(5) {
  [0]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(26) "Array to string conversion"
    [2]=>
    int(32)
  }
  [1]=>
  array(3) {
    [0]=>
    int(8192)
    [1]=>
    string(57) "Implicit conversion from float 1.5 to int loses precision"
    [2]=>
    int(32)
  }
  [2]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(29) "Undefined array key "missing""
    [2]=>
    int(32)
  }
  [3]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(29) "Undefined variable $undefined"
    [2]=>
    int(32)
  }
  [4]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    string(26) "Array to string conversion"
    [2]=>
    int(32)
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn func_args_context() {
    super::assert_php(
        r#"<?php
// func_num_args/func_get_args/func_get_arg look at `EX(prev_execute_data)`:
// the caller must be a function, not the main script or a closure's top level.
// func_get_arg validates its offset before that check (builtin_functions.c:266).
function show(callable $f): void {
    try {
        var_dump($f());
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

function one($a) {
    $a = 5;                                  // the argument is copied, not read back
    echo func_get_arg(0), "\n";
    var_dump(func_num_args(), func_get_args());
}
one(2);

// global scope: the main script is a code frame
show(fn() => func_num_args());
show(fn() => func_get_args());
show(fn() => func_get_arg(0));
show(fn() => func_get_arg(-1));              // the offset is checked first
show(fn() => func_get_arg(7));

// inside a function with no such argument
function two($a, $b) {
    show(fn() => func_get_arg(2));
}
two(1, 2);

// the argument list is the one the callee was called with, extras included
function variadic($a, ...$rest) {
    var_dump(func_num_args(), func_get_args());
}
variadic(1, 2, 3);

// a method sees its own arguments
class M {
    public function m($x) {
        var_dump(func_num_args(), func_get_arg(0));
    }
}
(new M)->m('m');

// after the main script returned, there is no caller frame at all
register_shutdown_function(function () {
    try {
        var_dump(func_num_args());
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
});
"#,
        r#"5
int(1)
array(1) {
  [0]=>
  int(5)
}
int(0)
array(0) {
}
func_get_arg(): Argument #1 ($position) must be less than the number of the arguments passed to the currently executed function
func_get_arg(): Argument #1 ($position) must be greater than or equal to 0
func_get_arg(): Argument #1 ($position) must be less than the number of the arguments passed to the currently executed function
func_get_arg(): Argument #1 ($position) must be less than the number of the arguments passed to the currently executed function
int(3)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
int(1)
string(1) "m"
int(0)
"#.as_bytes(),
        0,
    );
}

#[test]
fn fused_extra_arguments() {
    super::assert_php(
        super::shared::FUNCTIONS_FUSED_EXTRA_ARGUMENTS,
        b"array (\n  0 => 2,\n  1 => 'v',\n  2 => 'k',\n  3 => \n  array (\n    0 => 'v',\n    1 => 'k',\n  ),\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 1,\n    1 => 2,\n  ),\n  2 => 1,\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'a',\n    1 => 'b',\n  ),\n  2 => 1,\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'value0',\n    1 => 'key0',\n  ),\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'value1',\n    1 => 'key1',\n  ),\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'value2',\n    1 => 'key2',\n  ),\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'm',\n    1 => 'n',\n  ),\n)\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'zero',\n    1 => 'extra',\n  ),\n)\narray (\n  0 => 'local',\n  1 => 2,\n  2 => \n  array (\n    0 => 'x',\n    1 => 'y',\n  ),\n)\narray (\n  0 => 1,\n  1 => 2,\n  2 => \n  array (\n    0 => 'trace',\n    1 => 'extra',\n  ),\n)\narray (\n  0 => 7,\n  1 => 'extra',\n) ref=7\nException:boom:e\narray (\n  0 => \n  \\ExtraFinalizer::__set_state(array(\n     'id' => 'f',\n  )),\n  1 => 'tail',\n)finalize:f\n\narray (\n  0 => 2,\n  1 => \n  array (\n    0 => 'fiber',\n    1 => 'tail',\n  ),\n)\nNULL\narray (\n  0 => \n  array (\n    0 => 's',\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => 's',\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => \n    array (\n      0 => 'a',\n    ),\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => \n    array (\n      0 => 'a',\n    ),\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => \n    (object) array(\n    ),\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => \n    (object) array(\n    ),\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => 3,\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => 3,\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => 7,\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\narray (\n  0 => \n  array (\n    0 => 7,\n    1 => 'x',\n  ),\n  1 => 'unset',\n)\n",
        0,
    );
}

#[test]
fn fused_frame_transfer() {
    super::assert_php(
        super::shared::FUNCTIONS_FUSED_FRAME_TRANSFER,
        r#"array(6) {
  [0]=>
  array(4) {
    [0]=>
    int(2)
    [1]=>
    int(299)
    [2]=>
    array(1) {
      ["id"]=>
      int(299)
    }
    [3]=>
    string(3) "end"
  }
  [1]=>
  array(3) {
    [0]=>
    string(8) "instance"
    [1]=>
    string(13) "TransferChild"
    [2]=>
    array(4) {
      [0]=>
      int(2)
      [1]=>
      int(299)
      [2]=>
      array(1) {
        ["id"]=>
        int(299)
      }
      [3]=>
      string(3) "end"
    }
  }
  [2]=>
  array(2) {
    [0]=>
    string(13) "TransferChild"
    [1]=>
    array(4) {
      [0]=>
      int(2)
      [1]=>
      int(299)
      [2]=>
      array(1) {
        ["id"]=>
        int(299)
      }
      [3]=>
      string(3) "end"
    }
  }
  [3]=>
  array(3) {
    [0]=>
    string(8) "instance"
    [1]=>
    string(13) "TransferChild"
    [2]=>
    array(4) {
      [0]=>
      int(3)
      [1]=>
      int(299)
      [2]=>
      array(1) {
        ["id"]=>
        int(299)
      }
      [3]=>
      string(8) "captured"
    }
  }
  [4]=>
  array(3) {
    [0]=>
    string(8) "instance"
    [1]=>
    string(13) "TransferChild"
    [2]=>
    array(4) {
      [0]=>
      int(2)
      [1]=>
      int(299)
      [2]=>
      array(1) {
        ["id"]=>
        int(299)
      }
      [3]=>
      string(3) "end"
    }
  }
  [5]=>
  array(3) {
    [0]=>
    string(8) "instance"
    [1]=>
    string(13) "TransferChild"
    [2]=>
    array(4) {
      [0]=>
      int(3)
      [1]=>
      int(299)
      [2]=>
      array(1) {
        ["id"]=>
        int(299)
      }
      [3]=>
      string(4) "temp"
    }
  }
}
dropped receiver
dropped static
dropped closure
dropped function
done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fused_scalar_prefix() {
    super::assert_php(
        r#"<?php
// The first argument can force a fallback even when the extra scalar is valid.
// Re-enter from the undefined-variable handler, then reuse the same call site.
$cb = static function ($v) {
    return [$v, func_get_args(), debug_backtrace()[0]['args']];
};
$log = [];
set_error_handler(function ($level, $message) use (&$log, $cb) {
    $log[] = [$message, $cb(4, 42)];
    throw new ErrorException($message);
});
foreach (['plain','ref','undef','plain'] as $mode) {
    unset($v, $alias);
    if ($mode !== 'undef') $v = 19;
    if ($mode === 'ref') $alias =& $v;
    try { $log[] = $cb($v, 35); }
    catch (ErrorException $e) { $log[] = $e->getMessage(); }
    finally { $log[] = [$v ?? 'unset', $alias ?? 'unset']; }
}
restore_error_handler();
echo json_encode($log), "\n";
"#,
        b"[[19,[19,35],[19,35]],[19,\"unset\"],[19,[19,35],[19,35]],[19,19],[\"Undefined variable $v\",[4,[4,42],[4,42]]],\"Undefined variable $v\",[\"unset\",\"unset\"],[19,[19,35],[19,35]],[19,\"unset\"]]\n",
        0,
    );
}

#[test]
fn fused_scalar_tail() {
    super::assert_php(
        r#"<?php
// A single extra positional scalar lives after all of the callee's slots.
// A local and a temporary must not overwrite it. Check both call paths.
function inspectTail($item) {
    $local = $item + 1;
    return [$local, func_num_args(), func_get_arg(1), func_get_args(), debug_backtrace()[0]['args']];
}

$callback = static function ($item) {
    $local = $item + 1;
    return [$local, func_num_args(), func_get_arg(1), func_get_args(), debug_backtrace()[0]['args']];
};
foreach ([null, false, true, 0, 27, 3.5, 'key', ['key']] as $key) {
    echo json_encode([inspectTail(9, $key), $callback(9, $key)]), "\n";
}

// Force the ordinary path at the same site after a successful direct call.
function callTail($callback, $value, $key) {
    return $callback($value, $key);
}
foreach ([$callback, 'inspectTail', $callback] as $target) {
    foreach ([15, 'fallback', 16] as $key) {
        echo json_encode(callTail($target, 4, $key)), "\n";
    }
}

function changeTail(&$value) {
    ++$value;
    return func_get_args();
}
$value = 3;
echo json_encode([changeTail($value, 9), $value]), "\n";
try {
    $callback(item: 2, unknown: 4);
} catch (Error $e) {
    echo $e::class, ' ', $e->getMessage(), "\n";
}
echo json_encode($callback(...[6, 42])), "\n";

$events = [];
set_error_handler(function ($level, $message) use (&$events, $callback) {
    $events[] = [$message, $callback(7, 10)];
    throw new RuntimeException('stop');
});
try {
    $callback(8, $missing);
} catch (RuntimeException $e) {
    $events[] = $e->getMessage();
} finally {
    restore_error_handler();
    $events[] = $callback(8, 11);
}
echo json_encode($events), "\n";
"#,
        r#"[[10,2,null,[9,null],[9,null]],[10,2,null,[9,null],[9,null]]]
[[10,2,false,[9,false],[9,false]],[10,2,false,[9,false],[9,false]]]
[[10,2,true,[9,true],[9,true]],[10,2,true,[9,true],[9,true]]]
[[10,2,0,[9,0],[9,0]],[10,2,0,[9,0],[9,0]]]
[[10,2,27,[9,27],[9,27]],[10,2,27,[9,27],[9,27]]]
[[10,2,3.5,[9,3.5],[9,3.5]],[10,2,3.5,[9,3.5],[9,3.5]]]
[[10,2,"key",[9,"key"],[9,"key"]],[10,2,"key",[9,"key"],[9,"key"]]]
[[10,2,["key"],[9,["key"]],[9,["key"]]],[10,2,["key"],[9,["key"]],[9,["key"]]]]
[5,2,15,[4,15],[4,15]]
[5,2,"fallback",[4,"fallback"],[4,"fallback"]]
[5,2,16,[4,16],[4,16]]
[5,2,15,[4,15],[4,15]]
[5,2,"fallback",[4,"fallback"],[4,"fallback"]]
[5,2,16,[4,16],[4,16]]
[5,2,15,[4,15],[4,15]]
[5,2,"fallback",[4,"fallback"],[4,"fallback"]]
[5,2,16,[4,16],[4,16]]
[[4,9],4]
Error Unknown named parameter $unknown
[7,2,42,[6,42],[6,42]]
[["Undefined variable $missing",[8,2,10,[7,10],[7,10]]],"stop",[9,2,11,[8,11],[8,11]]]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn generator_by_ref_foreach() {
    super::assert_php(
        r#"<?php
// A non-by-ref generator cannot be iterated by reference; a by-ref generator
// can. Yielding a non-reference from a by-ref generator only warns.
function gen() {
    yield 1;
}
function &genRef() {
    $x = 1;
    yield $x;
}
foreach (gen() as &$v) {
    echo "unreachable\n";
}
"#,
        r#"
Fatal error: Uncaught Exception: You can only iterate a generator by-reference if it declared that it yields by-reference in /case.php:11
Stack trace:
#0 {main}
  thrown in /case.php on line 11
"#.as_bytes(),
        255,
    );
}

#[test]
fn generator_manual() {
    super::assert_php(super::shared::FUNCTIONS_GENERATOR_MANUAL, b"12", 0);
}

#[test]
fn generator_yield_by_ref_notice() {
    super::assert_php(
        r#"<?php
// A by-ref generator yielding a constant/temporary only warns, and still
// yields the value.
function &gen() {
    yield 1;
    yield 2 + 3;
    $x = 4;
    yield $x;
}
foreach (gen() as $k => &$v) {
    echo $k, ': ', $v, "\n";
}
"#,
        r#"
Notice: Only variable references should be yielded by reference in /case.php on line 5
0: 1

Notice: Only variable references should be yielded by reference in /case.php on line 6
1: 5
2: 4
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn generators() {
    super::assert_php(
        super::shared::FUNCTIONS_GENERATORS,
        b"0=>1 1=>2 2=>3 999=>end \n12 ret=3\nabc\n",
        0,
    );
}

#[test]
fn hot_method_arguments_and_foreach() {
    super::assert_php(
        super::shared::FUNCTIONS_HOT_METHOD_ARGUMENTS_AND_FOREACH,
        r#"string(13) "first274last6"
int(9)
string(26) "first274last6first274last6"
string(14) "first274last11"
int(14)
string(5) "09110"
int(17)
array(2) {
  ["Indirect modification of HotArrayProperties::$hooked is not allowed"]=>
  int(500)
  ["Cannot indirectly modify readonly property HotArrayProperties::$readonly"]=>
  int(500)
}
int(3)
int(11)
int(21)
array(1) {
  ["[[5],[[5]],[5,7,9]]"]=>
  int(80)
}
array(3) {
  [0]=>
  array(1) {
    [0]=>
    string(1) "a"
  }
  [1]=>
  array(1) {
    [0]=>
    int(3)
  }
  [2]=>
  array(1) {
    [1]=>
    string(4) "next"
  }
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    string(1) "a"
    [1]=>
    string(1) "b"
  }
  [1]=>
  array(2) {
    [0]=>
    int(3)
    [1]=>
    int(4)
  }
  [2]=>
  array(1) {
    [2]=>
    string(4) "next"
  }
}
array(3) {
  [0]=>
  array(1) {
    [0]=>
    string(7) "missing"
  }
  [1]=>
  array(1) {
    [0]=>
    NULL
  }
  [2]=>
  array(1) {
    [1]=>
    string(4) "next"
  }
}
array(3) {
  [0]=>
  array(1) {
    [0]=>
    string(1) "0"
  }
  [1]=>
  array(1) {
    [0]=>
    int(5)
  }
  [2]=>
  array(1) {
    [1]=>
    string(4) "next"
  }
}
array(4) {
  [0]=>
  string(5) "order"
  [1]=>
  int(3)
  [2]=>
  int(99)
  [3]=>
  string(14) "HotEventSource"
}
array(3) {
  [0]=>
  string(6) "order!"
  [1]=>
  int(99)
  [2]=>
  string(14) "HotEventSource"
}
array(1) {
  [0]=>
  bool(true)
}
int(50)
int(50)
array(1) {
  ["[[null],[null,38]]"]=>
  int(120)
}
[1197,197]
stop
[1197,197]
stop
[1197,197]
stop
[1197,197]
stop
string(9) "queue-120"
int(3)
bool(true)
string(9) "queue-120"
delivery stopped
delivery released
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn implicit_receiver() {
    super::assert_php(
        super::shared::FUNCTIONS_IMPLICIT_RECEIVER,
        r#"int(41)
int(42)
int(41)
implicit roots 0
int(42)
int(43)
int(42)
implicit roots 0
int(43)
int(44)
int(43)
implicit roots 0
int(44)
int(45)
int(44)
implicit roots 0
int(42)
explicit roots 1
bool(true)
int(41)
bool(true)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn literal_return_types() {
    super::assert_php(
        super::shared::FUNCTIONS_LITERAL_RETURN_TYPES,
        r#"7
7.5
ok
1
NULL
double
TypeError
strict-closure
implicit-type-error
true
false
cleanup-type-error
int
4
int(7)
int(7)
int(7)
float(7)
float(7)
float(7)
string(1) "1"
string(1) "1"
string(1) "1"
int(3)
int(3)
int(3)
invalid(): Return value must be of type int, string returned
invalid(): Return value must be of type int, string returned
invalid(): Return value must be of type int, string returned
int(7)
float(7)
string(1) "1"
int(3)
invalid(): Return value must be of type int, string returned
int(7)
float(7)
string(1) "1"
int(3)
invalid(): Return value must be of type int, string returned
int(7)
float(7)
string(1) "1"
int(3)
invalid(): Return value must be of type int, string returned
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn local_return_ownership() {
    super::assert_php(
        super::shared::FUNCTIONS_LOCAL_RETURN_OWNERSHIP,
        r#"finally 2
[[1],[1],[2],[1],[2]]
.
finally 2
[[1],[2],[2],[1],[2]]
x.
finally 2
[[1],[3],[2],[1],[2]]
xx.
before __destruct>transfer
after __destruct>transfer
used
row __destruct>transfer
before __destruct>transfer
row __destruct>transfer
after __destruct>transfer
done
[[1],[[2],[3]]]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn missing_return_type() {
    super::assert_php(
        r#"<?php
// An implicit "fall off the end" return violates every non-void return type,
// nullable and mixed included; the error names the closing brace's line.
function f(): mixed {}
function g(): ?iterable {}
function h(): ?int {
    if (false) {
        return 1;
    }
}
foreach (['f', 'g', 'h'] as $fn) {
    try {
        $fn();
    } catch (TypeError $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}

class C
{
    public function m(): int
    {
    }
}
try {
    (new C)->m();
} catch (TypeError $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

$cl = function (): string {
};
try {
    $cl();
} catch (TypeError $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// mixed still accepts an explicit `return;`... as a compile error with the hint
function k(): mixed { return; }
"#,
        r#"
Fatal error: A function with return type must return a value (did you mean "return null;" instead of "return;"?) in /case.php on line 40
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn named_args() {
    super::assert_php(
        r#"<?php
// named arguments: reordering, mixing, method calls
function f($a, $b, $c = 3) { return "$a$b$c"; }
echo f(b: 2, a: 1), "\n";
echo f(1, b: 2), "\n";
echo f(c: 9, a: 1, b: 2), "\n";
class C { function m($a, $b) { return "$a$b"; } }
$o = new C();
echo $o->m(b: 2, a: 1), "\n";
echo $o->m(1, b: 2), "\n";
// Exception::getTrace/getLine/getTraceAsString
function inner() { throw new RuntimeException("x"); }
function middle($v) { inner(); }
try { middle(5); } catch (RuntimeException $e) {
    echo $e->getLine(), " ", $e->getMessage(), "\n";
    $t = $e->getTrace();
    echo count($t), " frames\n";
    echo $t[0]["function"], " ", $t[0]["line"], "\n";
    echo $e->getTraceAsString(), "\n";
}
"#,
        r#"123
123
129
12
12
12 x
2 frames
inner 13
#0 /case.php(13): inner()
#1 /case.php(14): middle(5)
#2 {main}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn named_variadic_args() {
    super::assert_php(
        r#"<?php
// extra named args land in the variadic, but only debug_backtrace() sees them
function test($a, string ...$extra) {
    var_dump($a);
    var_dump($extra);
    var_dump(func_num_args());
    var_dump(func_get_args());
    $t = debug_backtrace()[0]["args"];
    var_dump(count($t));
}

function plain($a) {
    var_dump(debug_backtrace()[0]["args"]);
    var_dump(func_get_args());
}

test(b: 'b', a: 'a', c: 'c', extra: 'extra');
test('a', 'b', 'c', d: 'd');
plain(b: 1, a: 2);

function refs(&...$r) {
    foreach ($r as &$v) {
        $v++;
    }
}
$x = 0;
$y = 0;
refs(x: $x, y: $y);
var_dump($x, $y);
"#,
        r#"string(1) "a"
array(3) {
  ["b"]=>
  string(1) "b"
  ["c"]=>
  string(1) "c"
  ["extra"]=>
  string(5) "extra"
}
int(1)
array(1) {
  [0]=>
  string(1) "a"
}
int(4)
string(1) "a"
array(3) {
  [0]=>
  string(1) "b"
  [1]=>
  string(1) "c"
  ["d"]=>
  string(1) "d"
}
int(3)
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
int(4)

Fatal error: Uncaught Error: Unknown named parameter $b in /case.php:19
Stack trace:
#0 {main}
  thrown in /case.php on line 19
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn namespace_array_predicate() {
    super::assert_php(
        super::shared::FUNCTIONS_NAMESPACE_ARRAY_PREDICATE,
        r#"override
done
bool(true)
bool(false)
bool(true)
bool(true)
override
done
bool(true)
bool(false)
bool(true)
bool(true)
tail ArrayObject
override
tail ArrayObject
done
bool(true)
bool(false)
bool(false)
bool(true)
tail int
override
tail int
done
bool(false)
bool(false)
bool(false)
bool(false)
override
done
bool(true)
bool(false)
bool(true)
bool(true)
Predicate\wrong(): Return value must be of type int, true returned
bool(false)
NULL
Predicate\wrong(): Return value must be of type int, true returned
bool(false)
NULL
Predicate\wrong(): Return value must be of type int, true returned
bool(false)
NULL
local
bool(true)
bool(true)
bool(false)
local
bool(true)
bool(true)
bool(false)
local
bool(true)
bool(true)
bool(false)
shadow
bool(true)
array(0) {
}
shadow
bool(true)
array(0) {
}
shadow
bool(true)
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn namespace_query_guards() {
    super::assert_php(
        super::shared::FUNCTIONS_NAMESPACE_QUERY_GUARDS,
        r#"[true,true,1,1,true,true]
[true,true,1,1,false,false]
[true,true,1,0,false,false]
[true,true,1,0,false,false]
[true,true,1,1,false,false]
[true,true,1,1,true,true]
[true,true,1,1,true,true]
local changed
[true,3,3,3]
strlen(): Argument #1 ($string) must be of type string, int given at 6
0
callback
2
bool(true)
Undefined variable $arg at 41
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_match_sends() {
    super::assert_php(
        super::shared::FUNCTIONS_NESTED_MATCH_SENDS,
        r#"array(4) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "three"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [1]=>
  array(3) {
    [0]=>
    string(4) "four"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [2]=>
  array(3) {
    [0]=>
    string(4) "five"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [3]=>
  array(1) {
    [0]=>
    string(1) "a"
  }
}
array(4) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "three"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [1]=>
  array(3) {
    [0]=>
    string(4) "four"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [2]=>
  array(3) {
    [0]=>
    string(4) "five"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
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
}
array(4) {
  [0]=>
  array(3) {
    [0]=>
    string(5) "three"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [1]=>
  array(3) {
    [0]=>
    string(4) "four"
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [2]=>
  array(3) {
    [0]=>
    string(4) "five"
    [1]=>
    int(0)
    [2]=>
    int(2)
  }
  [3]=>
  array(0) {
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nodiscard_void_cast() {
    super::assert_php(
        r#"<?php
// `(void) f()` suppresses #[\NoDiscard]: the inner call's result counts as used
// and a FREE with FREE_VOID_CAST drops it (compile.c:5771).
#[\NoDiscard]
function flagged(): int {
    return 0;
}

#[\NoDiscard("custom hint")]
function hinted(): int {
    return 1;
}

(void) flagged();
(void) hinted();
// without the cast the warning appears
flagged();

class C {
    #[\NoDiscard]
    public function m(): int {
        return 2;
    }
    #[\NoDiscard]
    public static function s(): int {
        return 3;
    }
}
$c = new C;
(void) $c->m();
(void) C::s();
$c->m();

$closure = #[\NoDiscard] function (): int {
    return 4;
};
(void) $closure();
$closure();
"#,
        r#"
Warning: The return value of function flagged() should either be used or intentionally ignored by casting it as (void) in /case.php on line 17

Warning: The return value of method C::m() should either be used or intentionally ignored by casting it as (void) in /case.php on line 32

Warning: The return value of function {closure:/case.php:34}() should either be used or intentionally ignored by casting it as (void) in /case.php on line 38
"#.as_bytes(),
        0,
    );
}

#[test]
fn numeric_predicate() {
    super::assert_php(
        super::shared::FUNCTIONS_NUMERIC_PREDICATE,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
Undefined variable $missing
bool(false)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_argument_snapshots() {
    super::assert_php(
        super::shared::FUNCTIONS_OWNED_ARGUMENT_SNAPSHOTS,
        b"[\"first\",\"second\"]\n[\"reflected\",\"last\"]\nfirst,second,reflected,last\n[4,8]:4:8\n{\"left\":1,\"right\":2}\n",
        0,
    );
}

#[test]
fn owned_call_control() {
    super::assert_php(
        r#"<?php
function controlJoin(...$parts) { return implode('|', $parts); }
function controlGenerator() {
    return controlJoin('outer', controlJoin('inner', yield 'generator-pause', 'end'), 'tail');
}
$g = controlGenerator();
echo $g->current(), "\n";
$r = new ReflectionGenerator($g);
echo json_encode(array_column($r->getTrace(), 'function')), "\n";
unset($r);
$g->send('generator-value');
echo $g->getReturn(), "\n";
unset($g);
function controlFiberBody() {
    return controlJoin('fiber', controlJoin('inner', Fiber::suspend('fiber-pause'), 'end'), 'tail');
}
$f = new Fiber('controlFiberBody');
echo $f->start(), "\n";
$r = new ReflectionFiber($f);
echo json_encode(array_column($r->getTrace(), 'function')), "\n";
unset($r);
$f->resume('fiber-value');
echo $f->getReturn(), "\n";
unset($f);
class ControlPayload {
    function __construct(public string $name) {}
    function __destruct() { echo 'drop:', $this->name, "\n"; }
}
function controlThrow() { throw new Exception('argument failed'); }
try {
    controlJoin(new ControlPayload('outer'), controlJoin(new ControlPayload('inner'), controlThrow()));
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
gc_collect_cycles();
echo "done\n";
function controlAbandon() {
    controlJoin(new ControlPayload('generator-outer'), controlJoin(new ControlPayload('generator-inner'), yield 'abandon-pause'));
}
$g = controlAbandon();
echo $g->current(), "\n";
unset($g);
gc_collect_cycles();
echo "abandoned\n";
"#,
        r#"generator-pause
["controlGenerator"]
outer|inner|generator-value|end|tail
fiber-pause
["suspend","controlFiberBody"]
fiber|inner|fiber-value|end|tail
drop:inner
drop:outer
argument failed
done
abandon-pause
drop:generator-inner
drop:generator-outer
abandoned
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_frame_buffers() {
    super::assert_php(
        super::shared::FUNCTIONS_OWNED_FRAME_BUFFERS,
        r#"["a:b","c",3]
["first:default","named",3]
["callback:default","last",1]
["reflection:value","last",2]
[0,[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16],[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]]
["kept",["before:changed","kept"]]:before:changed
left
ownedFrameGenerator
right
["left","right"]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_generator_frames() {
    super::assert_php(
        super::shared::FUNCTIONS_OWNED_GENERATOR_FRAMES,
        r#"direct:first
ownedParkedFrame
direct:sent
direct:finally
direct:return
child:first
child:delegated
child:finally
child:return
closed:first
closed:finally
thrown:first
thrown:finally
injected
fiber:first
fiber:resumed
fiber:finally
fiber:return
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_magic_buffers() {
    super::assert_php(
        super::shared::FUNCTIONS_OWNED_MAGIC_BUFFERS,
        r#"empty:[]
0
three:["a","b","c"]
3
many:[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]
17
named:{"first":"one","last":"two"}
2
static:missing:[1,2,3]
3
callback:["kept"]
1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn param_types() {
    super::assert_php(
        r#"<?php
function f(int $x, string $s, float $y) { return $s . "|" . $x . "|" . ($y + 0.5); }
echo f("5", 7, "2"), "\n";
try { f("abc", 1, 1); } catch (TypeError $e) { echo "TypeError\n"; }
echo f(3, "a", 1), "\n";
"#,
        b"7|5|2.5\nTypeError\na|3|1.5\n",
        0,
    );
}

#[test]
fn pending_call_growth() {
    super::assert_php(
        super::shared::FUNCTIONS_PENDING_CALL_GROWTH,
        r#"ihgfedcbaint(9)
ihgfedcbaint(10)
interrupted
ihgfedcbaint(11)
string(7) "waiting"
ihgfedcbaint(12)
ihgfedcbaint(13)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pending_entry() {
    super::assert_php(
        super::shared::FUNCTIONS_PENDING_ENTRY,
        r#"array(4) {
  [0]=>
  NULL
  [1]=>
  string(7) "default"
  [2]=>
  int(8)
  [3]=>
  array(1) {
    [0]=>
    NULL
  }
}
array(4) {
  [0]=>
  NULL
  [1]=>
  bool(false)
  [2]=>
  int(2)
  [3]=>
  array(4) {
    [0]=>
    NULL
    [1]=>
    bool(false)
    [2]=>
    int(2)
    [3]=>
    int(3)
  }
}
array(4) {
  [0]=>
  NULL
  [1]=>
  string(7) "default"
  [2]=>
  int(9)
  [3]=>
  array(3) {
    [0]=>
    NULL
    [1]=>
    string(7) "default"
    [2]=>
    int(9)
  }
}
array(4) {
  [0]=>
  NULL
  [1]=>
  NULL
  [2]=>
  int(8)
  [3]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    NULL
  }
}
array(2) {
  [0]=>
  NULL
  [1]=>
  NULL
}
default
array(5) {
  [0]=>
  NULL
  [1]=>
  bool(true)
  [2]=>
  int(0)
  [3]=>
  NULL
  [4]=>
  string(4) "tail"
}
array(3) {
  [0]=>
  NULL
  [1]=>
  int(15)
  [2]=>
  array(2) {
    [0]=>
    int(4)
    [1]=>
    int(5)
  }
}
int(15)
pendingTyped(): Argument #2 ($b) must be of type int, array given, called in /case.php on line 32
array(4) {
  [0]=>
  bool(false)
  [1]=>
  string(7) "default"
  [2]=>
  int(8)
  [3]=>
  array(1) {
    [0]=>
    bool(false)
  }
}
array(4) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  int(2)
  [3]=>
  array(4) {
    [0]=>
    bool(false)
    [1]=>
    bool(false)
    [2]=>
    int(2)
    [3]=>
    int(3)
  }
}
array(4) {
  [0]=>
  bool(false)
  [1]=>
  string(7) "default"
  [2]=>
  int(9)
  [3]=>
  array(3) {
    [0]=>
    bool(false)
    [1]=>
    string(7) "default"
    [2]=>
    int(9)
  }
}
array(4) {
  [0]=>
  bool(false)
  [1]=>
  NULL
  [2]=>
  int(8)
  [3]=>
  array(2) {
    [0]=>
    bool(false)
    [1]=>
    NULL
  }
}
array(2) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
}
default
array(5) {
  [0]=>
  bool(false)
  [1]=>
  bool(true)
  [2]=>
  int(0)
  [3]=>
  bool(false)
  [4]=>
  string(4) "tail"
}
array(3) {
  [0]=>
  bool(false)
  [1]=>
  int(15)
  [2]=>
  array(2) {
    [0]=>
    int(4)
    [1]=>
    int(5)
  }
}
int(15)
pendingTyped(): Argument #2 ($b) must be of type int, array given, called in /case.php on line 32
array(4) {
  [0]=>
  int(0)
  [1]=>
  string(7) "default"
  [2]=>
  int(8)
  [3]=>
  array(1) {
    [0]=>
    int(0)
  }
}
array(4) {
  [0]=>
  int(0)
  [1]=>
  bool(false)
  [2]=>
  int(2)
  [3]=>
  array(4) {
    [0]=>
    int(0)
    [1]=>
    bool(false)
    [2]=>
    int(2)
    [3]=>
    int(3)
  }
}
array(4) {
  [0]=>
  int(0)
  [1]=>
  string(7) "default"
  [2]=>
  int(9)
  [3]=>
  array(3) {
    [0]=>
    int(0)
    [1]=>
    string(7) "default"
    [2]=>
    int(9)
  }
}
array(4) {
  [0]=>
  int(0)
  [1]=>
  NULL
  [2]=>
  int(8)
  [3]=>
  array(2) {
    [0]=>
    int(0)
    [1]=>
    NULL
  }
}
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(0)
}
default
array(5) {
  [0]=>
  int(0)
  [1]=>
  bool(true)
  [2]=>
  int(0)
  [3]=>
  int(0)
  [4]=>
  string(4) "tail"
}
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(15)
  [2]=>
  array(2) {
    [0]=>
    int(4)
    [1]=>
    int(5)
  }
}
int(15)
pendingTyped(): Argument #2 ($b) must be of type int, array given, called in /case.php on line 32
array(4) {
  [0]=>
  string(5) "input"
  [1]=>
  string(7) "default"
  [2]=>
  int(8)
  [3]=>
  array(1) {
    [0]=>
    string(5) "input"
  }
}
array(4) {
  [0]=>
  string(5) "input"
  [1]=>
  bool(false)
  [2]=>
  int(2)
  [3]=>
  array(4) {
    [0]=>
    string(5) "input"
    [1]=>
    bool(false)
    [2]=>
    int(2)
    [3]=>
    int(3)
  }
}
array(4) {
  [0]=>
  string(5) "input"
  [1]=>
  string(7) "default"
  [2]=>
  int(9)
  [3]=>
  array(3) {
    [0]=>
    string(5) "input"
    [1]=>
    string(7) "default"
    [2]=>
    int(9)
  }
}
array(4) {
  [0]=>
  string(5) "input"
  [1]=>
  NULL
  [2]=>
  int(8)
  [3]=>
  array(2) {
    [0]=>
    string(5) "input"
    [1]=>
    NULL
  }
}
array(2) {
  [0]=>
  string(5) "input"
  [1]=>
  string(5) "input"
}
default
array(5) {
  [0]=>
  string(5) "input"
  [1]=>
  bool(true)
  [2]=>
  int(0)
  [3]=>
  string(5) "input"
  [4]=>
  string(4) "tail"
}
array(3) {
  [0]=>
  string(5) "input"
  [1]=>
  int(15)
  [2]=>
  array(2) {
    [0]=>
    int(4)
    [1]=>
    int(5)
  }
}
int(15)
pendingTyped(): Argument #2 ($b) must be of type int, array given, called in /case.php on line 32
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn positional_entry() {
    super::assert_php(
        super::shared::FUNCTIONS_POSITIONAL_ENTRY,
        r#"array(5) {
  [0]=>
  int(0)
  [1]=>
  int(5)
  [2]=>
  int(6)
  [3]=>
  array(2) {
    [0]=>
    string(4) "base"
    [1]=>
    int(10)
  }
  [4]=>
  int(3)
}
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(5)
  [2]=>
  int(3)
  [3]=>
  array(2) {
    [0]=>
    int(0)
    [1]=>
    int(5)
  }
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(0)
  [3]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(0)
  }
}
array(5) {
  [0]=>
  int(0)
  [1]=>
  int(5)
  [2]=>
  int(7)
  [3]=>
  array(1) {
    [0]=>
    int(10)
  }
  [4]=>
  int(5)
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "key"
}
array(5) {
  [0]=>
  int(1)
  [1]=>
  int(5)
  [2]=>
  int(6)
  [3]=>
  array(2) {
    [0]=>
    string(4) "base"
    [1]=>
    int(10)
  }
  [4]=>
  int(3)
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(5)
  [2]=>
  int(3)
  [3]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(5)
  }
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(1)
  [3]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(1)
  }
}
array(5) {
  [0]=>
  int(1)
  [1]=>
  int(5)
  [2]=>
  int(7)
  [3]=>
  array(1) {
    [0]=>
    int(10)
  }
  [4]=>
  int(5)
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  string(3) "key"
}
array(5) {
  [0]=>
  int(2)
  [1]=>
  int(5)
  [2]=>
  int(6)
  [3]=>
  array(2) {
    [0]=>
    string(4) "base"
    [1]=>
    int(10)
  }
  [4]=>
  int(3)
}
array(4) {
  [0]=>
  int(2)
  [1]=>
  int(5)
  [2]=>
  int(3)
  [3]=>
  array(2) {
    [0]=>
    int(2)
    [1]=>
    int(5)
  }
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(2)
  [3]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(2)
  }
}
array(5) {
  [0]=>
  int(2)
  [1]=>
  int(5)
  [2]=>
  int(7)
  [3]=>
  array(1) {
    [0]=>
    int(10)
  }
  [4]=>
  int(5)
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  string(3) "key"
}
array(2) {
  [0]=>
  int(11)
  [1]=>
  string(3) "key"
}
int(11)
Too few arguments to function entryMissing(), 2 passed in /case.php on line 25 and exactly 3 expected
entryMixed(): Argument #3 ($c) must be of type int, array given, called in /case.php on line 30
Too few arguments to function entryMissing(), 2 passed in /case.php on line 25 and exactly 3 expected
entryMixed(): Argument #3 ($c) must be of type int, array given, called in /case.php on line 30
default
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(3)
  [2]=>
  string(12) "EntryDefault"
}
array(3) {
  [0]=>
  string(10) "EntryChild"
  [1]=>
  int(0)
  [2]=>
  string(8) "optional"
}
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(2)
  [2]=>
  int(3)
  [3]=>
  array(1) {
    [0]=>
    int(0)
  }
}
int(4)
default
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(3)
  [2]=>
  string(12) "EntryDefault"
}
array(3) {
  [0]=>
  string(10) "EntryChild"
  [1]=>
  int(1)
  [2]=>
  string(8) "optional"
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
  [3]=>
  array(1) {
    [0]=>
    int(1)
  }
}
int(5)
default
array(3) {
  [0]=>
  int(2)
  [1]=>
  int(3)
  [2]=>
  string(12) "EntryDefault"
}
array(3) {
  [0]=>
  string(10) "EntryChild"
  [1]=>
  int(2)
  [2]=>
  string(8) "optional"
}
array(4) {
  [0]=>
  int(2)
  [1]=>
  int(2)
  [2]=>
  int(3)
  [3]=>
  array(1) {
    [0]=>
    int(2)
  }
}
int(6)
"#.as_bytes(),
        0,
    );
}

#[test]
fn positional_sources() {
    super::assert_php(
        super::shared::FUNCTIONS_POSITIONAL_SOURCES,
        r#"array(5) {
  [0]=>
  bool(true)
  [1]=>
  string(6) "normal"
  [2]=>
  array(2) {
    [0]=>
    string(8) "original"
    [1]=>
    string(5) "local"
  }
  [3]=>
  int(4)
  [4]=>
  int(4)
}
array(1) {
  [0]=>
  string(8) "original"
}
array(5) {
  [0]=>
  bool(true)
  [1]=>
  string(5) "alias"
  [2]=>
  array(2) {
    [0]=>
    string(8) "original"
    [1]=>
    string(5) "local"
  }
  [3]=>
  int(4)
  [4]=>
  int(4)
}
array(1) {
  [0]=>
  string(8) "original"
}
Undefined variable $last
array(5) {
  [0]=>
  bool(true)
  [1]=>
  string(7) "reentry"
  [2]=>
  array(1) {
    [0]=>
    string(5) "local"
  }
  [3]=>
  int(42)
  [4]=>
  int(4)
}
array(5) {
  [0]=>
  bool(true)
  [1]=>
  string(7) "missing"
  [2]=>
  array(2) {
    [0]=>
    string(8) "original"
    [1]=>
    string(5) "local"
  }
  [3]=>
  NULL
  [4]=>
  int(4)
}
array(1) {
  [0]=>
  string(8) "original"
}
Undefined variable $last
interrupted send
array(5) {
  [0]=>
  bool(true)
  [1]=>
  string(5) "again"
  [2]=>
  array(2) {
    [0]=>
    string(8) "original"
    [1]=>
    string(5) "local"
  }
  [3]=>
  int(4)
  [4]=>
  int(4)
}
array(1) {
  [0]=>
  string(8) "original"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn positional_value_prefix() {
    super::assert_php(
        super::shared::FUNCTIONS_POSITIONAL_VALUE_PREFIX,
        r#"int(293100)
array(3) {
  [0]=>
  int(300)
  [1]=>
  int(300)
  [2]=>
  int(599)
}
int(8)
Undefined variable $last
int(1)
int(8)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn prepared_builtin_results() {
    super::assert_php(
        super::shared::FUNCTIONS_PREPARED_BUILTIN_RESULTS,
        r#"int(1)
bool(true)
int(0)
int(1)
int(1)
bool(false)
bool(false)
int(0)
bool(false)
bool(false)
int(0)
bool(true)
int(0)
int(0)
int(0)
int(0)
bool(true)
int(3)
int(0)
int(0)
coerce
release
bool(true)
bool(true)
TypeError strpos(): Argument #3 ($offset) must be of type int, array given
ValueError strpos(): Argument #3 ($offset) must be contained in argument #1 ($haystack)
Undefined variable $undefined
strpos(): Passing null to parameter #2 ($needle) of type string is deprecated
int(0)
array(2) {
  [0]=>
  string(3) "one"
  [1]=>
  string(3) "two"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_builtin_arguments() {
    super::assert_php(
        super::shared::FUNCTIONS_PROPERTY_BUILTIN_ARGUMENTS,
        b"bool(false)\nstring(4) \"abcd\"\nstring(4) \"abcd\"\nint(6)\nint(4)\nint(3)\nstring(7) \"abcd,ef\"\nstring(4) \"abcd\"\narray(2) {\n  [0]=>\n  string(2) \"ab\"\n  [1]=>\n  string(2) \"ab\"\n}\nbool(false)\nstring(0) \"\"\nstring(0) \"\"\nint(6)\nint(0)\nint(0)\nstring(7) \"abcd,ef\"\nstring(0) \"\"\narray(2) {\n  [0]=>\n  string(2) \"ab\"\n  [1]=>\n  string(2) \"ab\"\n}\nbool(false)\nstring(1) \"a\"\nstring(1) \" \"\nint(6)\nint(1)\nint(1)\nstring(7) \"abcd,ef\"\nstring(1) \"a\"\narray(2) {\n  [0]=>\n  string(2) \"ab\"\n  [1]=>\n  string(2) \"ab\"\n}\nbool(false)\nstring(2) \"ab\"\nstring(2) \"ab\"\nint(6)\nint(2)\nint(2)\nstring(7) \"abcd,ef\"\nstring(2) \"ab\"\narray(2) {\n  [0]=>\n  string(2) \"ab\"\n  [1]=>\n  string(2) \"ab\"\n}\nstart\nstring(3) \"nit\"\nstart\nbool(false)\nstart\nint(3)\nget text\nget start\nget length\nstring(2) \"y,\"\nget text\nget start\nint(2)\nget text\nget start\nget length\nint(1)\nstring(1) \"f\"\nbool(false)\nint(1)\nstring(3) \"\0 a\"\nint(6)\nint(0)\nstring(3) \"abc\"\nint(6)\nint(3)\nstring(0) \"\"\nstrpos(): Argument #3 ($offset) must be contained in argument #1 ($haystack)\nsubstr(): Argument #2 ($offset) must be of type int, array given\nUndefined property: PropertyArguments\\Window::$start\nsubstr(): Passing null to parameter #2 ($offset) of type int is deprecated\nstring(3) \"\0 a\"\nUndefined property: PropertyArguments\\Window::$start\nstrpos(): Passing null to parameter #3 ($offset) of type int is deprecated\nint(6)\nUndefined property: PropertyArguments\\Window::$start\nstrcspn(): Passing null to parameter #3 ($offset) of type int is deprecated\nint(0)\nstring(8) \"replaced\"\nstring(8) \"replaced\"\nstring(8) \"replaced\"\nstring(8) \"replaced\"\nstring(8) \"replaced\"\nstring(8) \"replaced\"\n",
        0,
    );
}

#[test]
fn protected_temporaries() {
    super::assert_php(
        super::shared::FUNCTIONS_PROTECTED_TEMPORARIES,
        r#"new owner
new ok
2:11
end 7
drop owner
drop ok
2
new owner
new fail
Exception:4
end 7
drop owner
4
TypeError:38
end 7
38
TypeError:38
end 7
38
new owner
new ok
2:9.2233720368548E+18
end 7
drop owner
drop ok
19
new owner
new fail
Exception:4
end 7
drop owner
4
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn recycled_call_slots() {
    super::assert_php(
        super::shared::FUNCTIONS_RECYCLED_CALL_SLOTS,
        r#"[0,"set",0,2]
drop pending0 ["during","default",null,1]
send
[[0,"set",0,2],[0,"default",null,1],null,2]
drop extra0 ["during","default",null,1]
[0,"extra",null,3]
drop park0 ["during","default",null,1]
[0,"default",null,1]
[1,"set",1,2]
drop pending1 ["during","default",null,1]
send
[[1,"set",1,2],[1,"default",null,1],null,2]
drop extra1 ["during","default",null,1]
[1,"extra",null,3]
drop park1 ["during","default",null,1]
[1,"default",null,1]
[2,"set",2,2]
drop pending2 ["during","default",null,1]
send
[[2,"set",2,2],[2,"default",null,1],null,2]
drop extra2 ["during","default",null,1]
[2,"extra",null,3]
drop park2 ["during","default",null,1]
[2,"default",null,1]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn reference_location_reentry() {
    super::assert_php(
        super::shared::FUNCTIONS_REFERENCE_LOCATION_REENTRY,
        r#"Implicit conversion from float 1.5 to int loses precision
array(0) {
}
array(1) {
  ["handler"]=>
  int(11)
}
array(1) {
  ["handler"]=>
  int(11)
}
Array to string conversion
string(10) "startArray"
string(10) "startArray"
string(11) "replacement"
string(7) "cleanup"
string(7) "cleanup"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn resolved_builtin_paths() {
    super::assert_php(
        super::shared::FUNCTIONS_RESOLVED_BUILTIN_PATHS,
        r#"[true,false,false,false,false,false,false,false]
[true,false,false,false,false,false,false,false]
[true,false,false,false,false,false,false,false]
[false,false,true,false,false,false,false,false]
[false,false,false,true,false,false,false,true]
[false,false,false,true,false,false,false,true]
[false,false,false,false,true,false,false,true]
[false,false,false,false,false,true,false,true]
[false,true,false,false,false,false,false,true]
[false,false,false,false,false,false,true,false]
[false,false,false,false,false,false,false,false]
[true,false,false,false,false,false,false,false]
bool(true)
bool(true)
bool(true)
Undefined variable $x
bool(false)
string(6) "custom"
string(6) "custom"
string(6) "custom"
string(6) "custom"
string(6) "custom"
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(3)
  [2]=>
  int(4)
}
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(3)
  [2]=>
  int(4)
}
array(3) {
  [0]=>
  int(2)
  [1]=>
  int(2)
  [2]=>
  int(4)
}
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(2)
  [2]=>
  bool(false)
}
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(0)
  [2]=>
  bool(false)
}
strpos(): Argument #3 ($offset) must be contained in argument #1 ($haystack)
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(4)
  [2]=>
  int(0)
}
get text
get text
get text
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(0)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn resolved_namespace_builtin() {
    super::assert_php(
        super::shared::FUNCTIONS_RESOLVED_NAMESPACE_BUILTIN,
        b"6000:6000\nshadow\n",
        0,
    );
}

#[test]
fn resolved_prefix_guards() {
    super::assert_php(
        super::shared::FUNCTIONS_RESOLVED_PREFIX_GUARDS,
        r#"int(3)
int(3)
NULL
NULL
int(7)
int(7)
string(3) "two"
string(3) "two"
string(3) "two"
string(3) "two"
fallback 2
string(7) "missing"
string(6) "absent"
int(3)
int(3)
key
3
3
fallback 3
missing
string(7) "changed"
array(1) {
  [0]=>
  string(7) "changed"
}
bool(false)
bool(false)
bool(false)
string(8) "override"
get
bool(false)
get
bool(false)
string(4) "next"
bool(false)
"default"
null
9
{}
false
"default"
Cannot access offset of type array on array
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn return_argument() {
    super::assert_php(
        super::shared::FUNCTIONS_RETURN_ARGUMENT,
        r#"int(4202499)
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(3)
  [2]=>
  array(2) {
    [0]=>
    int(4)
    ["tail"]=>
    int(5)
  }
  [3]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    int(3)
    [2]=>
    int(4)
  }
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  array(0) {
  }
  [3]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
}
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  array(1) {
    [0]=>
    string(1) "b"
  }
}
array(2) {
  [0]=>
  string(5) "magic"
  [1]=>
  array(2) {
    [0]=>
    int(5)
    ["extra"]=>
    int(6)
  }
}
int(5)
array(4) {
  [0]=>
  int(41)
  [1]=>
  NULL
  [2]=>
  array(0) {
  }
  [3]=>
  array(2) {
    [0]=>
    int(41)
    [1]=>
    NULL
  }
}
string(7) "changed"
Only variables should be passed by reference
int(10)
drop temporary
drop first
stopped
string(5) "pause"
array(4) {
  [0]=>
  string(3) "one"
  [1]=>
  string(3) "two"
  [2]=>
  array(0) {
  }
  [3]=>
  array(2) {
    [0]=>
    string(3) "one"
    [1]=>
    string(3) "two"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn return_assignment() {
    super::assert_php(
        super::shared::FUNCTIONS_RETURN_ASSIGNMENT,
        r#"drop callee
drop caller
array(1) {
  ["item"]=>
  int(2)
}
array(1) {
  ["item"]=>
  int(2)
}
array(1) {
  ["item"]=>
  int(7)
}
int(19)
int(23)
int(12)
string(7) "stopped"
int(12)
array(1) {
  ["item"]=>
  string(5) "chain"
}
string(5) "chain"
array(2) {
  [0]=>
  int(13)
  [1]=>
  array(1) {
    ["item"]=>
    int(13)
  }
}
string(5) "pause"
array(1) {
  ["item"]=>
  string(7) "resumed"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn return_conversion_exception() {
    super::assert_php(
        super::shared::FUNCTIONS_RETURN_CONVERSION_EXCEPTION,
        r#"int(7)
int(7)
8192 receiveInt
RuntimeException conversion at 17
8192 returnInt
TypeError returnInt(): Return value must be of type int, string returned at 3
RuntimeException conversion at 17
8192 receiveInt
RuntimeException conversion at 17
8192 returnInt
TypeError returnInt(): Return value must be of type int, float returned at 3
RuntimeException conversion at 17
int(42)
int(42)
8192 receiveInt
RuntimeException conversion at 17
8192 returnInt
TypeError returnInt(): Return value must be of type int, string returned at 3
RuntimeException conversion at 17
string(2) "ok"
TypeError returnText(): Return value must be of type string, FailedCast returned at 4
RuntimeException cast at 7
string(5) "again"
TypeError returnText(): Return value must be of type string, FailedCast returned at 4
RuntimeException cast at 7
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn return_local_transitions() {
    super::assert_php(
        super::shared::FUNCTIONS_RETURN_LOCAL_TRANSITIONS,
        r#"[{"i":0},null,null]
[{"i":1},{"i":0},null]
drop old2 __destruct>localTransitions
[{"i":2},{"i":0},null]
drop old3 __destruct>localTransitions
drop failed
[{"i":3},{"i":0},null]
no value
[{"i":3},{"i":0},null]
[{"i":5},{"i":0},{"i":5}]
[{"i":6},{"i":0},{"i":6}]
[{"i":7},{"i":7},{"i":8}]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn scalar_array_dimension_elision() {
    super::assert_php(
        r#"<?php
function scalar_array_dimension_target() {
    return [0];
}

function two_element_array_target() {
    return [0, 1];
}

$value = 3;
scalar_array_dimension_target()[0] = $value;
scalar_array_dimension_target()[1] = $value;
scalar_array_dimension_target()['0'] = $value;
two_element_array_target()[0] = $value;

// A used assignment result must retain the ordinary dimension semantics.
$assigned = scalar_array_dimension_target()[0] = $value;
var_dump($assigned);
"#,
        b"int(3)\n",
        0,
    );
}

#[test]
fn scalar_array_return() {
    super::assert_php(
        r#"<?php
function scalar_array_return() { return [0]; }
function string_array_return() { return ['x']; }

scalar_array_return()[0] = 3;
$value = scalar_array_return();
$value[0] = 4;
string_array_return()[0] = 'y';

var_export([$value, string_array_return()]);
"#,
        b"array (\n  0 => \n  array (\n    0 => 4,\n  ),\n  1 => \n  array (\n    0 => 'x',\n  ),\n)",
        0,
    );
}

#[test]
fn stack_argument_reservations() {
    super::assert_php(
        super::shared::FUNCTIONS_STACK_ARGUMENT_RESERVATIONS,
        r#"paused a
paused b
["a","local","a!","a",["a","local","a!"]]
release 0 ["again","none",null,null,["again"]]
stop
[1,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24]
[1,"none",0,null,[1,"none",0]]
["outer",["inner","local",null,"inner",["inner","local"]],null,null,["outer",["inner","local",null,"inner",["inner","local"]]]]
["forward",{"0":0,"1":1,"flag":true}]
beginBEGIN
release 1 ["again","none",null,null,["again"]]
stop
[2,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24]
[2,"none",1,null,[2,"none",1]]
["outer",["inner","local",null,"inner",["inner","local"]],null,null,["outer",["inner","local",null,"inner",["inner","local"]]]]
["forward",{"0":1,"1":2,"flag":true}]
beginBEGIN
release 2 ["again","none",null,null,["again"]]
stop
[3,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24]
[3,"none",2,null,[3,"none",2]]
["outer",["inner","local",null,"inner",["inner","local"]],null,null,["outer",["inner","local",null,"inner",["inner","local"]]]]
["forward",{"0":2,"1":3,"flag":true}]
beginBEGIN
["b","finish","b!",null,["b","finish","b!"]]
array(2) {
  [0]=>
  int(12)
  [1]=>
  int(6)
}
array(2) {
  [0]=>
  int(6)
  [1]=>
  int(6)
}
array(2) {
  [0]=>
  int(12)
  [1]=>
  int(6)
}
array(2) {
  [0]=>
  int(12)
  [1]=>
  int(6)
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn static_global() {
    super::assert_php(
        r#"<?php
function counter() {
    static $n = 0;
    return ++$n;
}
echo counter(), counter(), counter(), "\n";
$g = 1;
function useGlobal() {
    global $g;
    $g = $g + 10;
    return $g;
}
echo useGlobal(), " ", $g, "\n";
"#,
        b"123\n11 11\n",
        0,
    );
}

#[test]
fn strlen_opcode() {
    super::assert_php(
        super::shared::FUNCTIONS_STRLEN_OPCODE,
        r#"int(4)
int(4)
int(3)
int(4)
int(2)
int(0)
int(4)
int(4)
int(4)
__toString
object(LengthText)#1 (0) refcount(4){
}
__toString
object(LengthText)#2 (0) refcount(4){
}
destroyed
int(4)
int(4)
destroyed
string(67) "strlen(): Argument #1 ($string) must be of type string, array given"
int(0)
2:Undefined variable $undefined:34
8192:strlen(): Passing null to parameter #1 ($string) of type string is deprecated:34
int(0)
strlen(): Argument #1 ($string) must be of type string, int given
string(9) "namespace"
int(3)
int(3)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn temporary_branch_order() {
    super::assert_php(
        super::shared::FUNCTIONS_TEMPORARY_BRANCH_ORDER,
        r#"drop
branch
drop
and
drop
drop
branch
drop
and
drop
drop
branch
drop
and
drop
drop
branch
drop
and
drop
drop
branch
drop
and
drop
loop
drop
loop
drop
loop
drop
loop
end
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn type_predicate_opcodes() {
    super::assert_php(
        super::shared::FUNCTIONS_TYPE_PREDICATE_OPCODES,
        r#"array(12) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(false)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(true)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(true)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(true)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(true)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  bool(true)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(true)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(true)
  [6]=>
  bool(true)
  [7]=>
  bool(false)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(true)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(true)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(true)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(true)
  [8]=>
  bool(false)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(true)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(true)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(false)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(true)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
  [11]=>
  bool(false)
}
array(12) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(false)
  [9]=>
  bool(true)
  [10]=>
  bool(false)
  [11]=>
  bool(false)
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
temporary destroyed
bool(true)
Undefined variable $missing @ 25
bool(true)
Undefined variable $another_missing
is_array() expects exactly 1 argument, 0 given
is_array() expects exactly 1 argument, 2 given
string(6) "shadow"
bool(true)
bool(true)
[[true,false,false,false,false,false,false,false,false,false,false],[true,false,false]]
[[false,true,false,false,false,false,false,false,false,false,true],[false,false,false]]
[[false,false,true,true,true,false,false,false,false,false,true],[false,false,false]]
[[false,false,false,false,false,true,true,false,false,false,true],[false,false,false]]
[[false,false,false,false,false,false,false,true,false,false,true],[false,true,false]]
[[false,false,false,false,false,false,false,false,true,false,false],[false,false,true]]
[[false,false,false,false,false,false,false,false,false,true,false],[false,false,false]]
[[false,false,false,false,false,false,false,false,false,false,false],[false,false,false]]
[false,false,false,false,false,false,false,false,false,false,false]
bool(true)
bool(true)
string(4) "late"
array(11) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  bool(false)
  [5]=>
  bool(false)
  [6]=>
  bool(false)
  [7]=>
  bool(false)
  [8]=>
  bool(true)
  [9]=>
  bool(false)
  [10]=>
  bool(false)
}
string(4) "late"
bool(true)
bool(true)
string(4) "late"
bool(true)
bool(true)
string(4) "late"
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_call_values() {
    super::assert_php(
        super::shared::FUNCTIONS_TYPED_CALL_VALUES,
        r#"bool(true)
int(1)
int(1)
bool(true)
bool(false)
bool(false)
bool(true)
NULL
NULL
bool(true)
string(10) "TypedOther"
string(10) "TypedOther"
bool(true)
int(17)
int(17)
bool(true)
string(10) "TypedInput"
string(10) "TypedInput"
bool(true)
int(0)
int(0)
bool(true)
string(10) "TypedOther"
string(10) "TypedOther"
array(3) {
  [0]=>
  int(1)
  [1]=>
  bool(true)
  [2]=>
  bool(true)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
}
float(7)
int(34)
int(34)
int(5)
string(6) "called"
TypeError argument
typedStrictFailure(): Return value must be of type TypedMarker|false, array returned
TypeError argument
typedStrictFailure(): Return value must be of type TypedMarker|false, stdClass returned
string(10) "TypedOther"
string(10) "TypedOther"
TypeError argument
typedStrictFailure(): Return value must be of type TypedMarker|false, stdClass returned
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn unpack_argument_aliases() {
    super::assert_php(
        super::shared::FUNCTIONS_UNPACK_ARGUMENT_ALIASES,
        r#"array(4) {
  [0]=>
  int(310)
  [1]=>
  int(609)
  [2]=>
  int(903)
  [3]=>
  int(899)
}
int(10)
int(10)
array(2) {
  [0]=>
  int(3)
  [2]=>
  int(10)
}
array(2) {
  [0]=>
  int(3)
  [2]=>
  int(7)
}
int(10)
array(2) {
  ["a"]=>
  int(4)
  ["b"]=>
  int(10)
}
int(13)
int(8)
int(13)
int(8)
int(13)
int(13)
int(18)
int(18)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn unset_local() {
    super::assert_php(
        r#"<?php
function clearLocal($value) {
    $copy = $value;
    unset($copy, $copy);
    var_dump(isset($copy), array_key_exists('copy', get_defined_vars()), $value);
    $copy = 'restored';
    $alias =& $copy;
    unset($copy);
    var_dump($alias, isset($copy));
}
foreach ([null, false, 17, 1.5, str_repeat('x', 8), ['a']] as $value) clearLocal($value);

class UnsetObserver {
    public function __destruct() {
        echo "destruct\n";
        clearLocal('nested');
    }
}
$observer = new UnsetObserver();
echo "before\n";
unset($observer);
echo "after\n";

function clearInEval() {
    $local = 'caller';
    eval('unset($local);');
    var_dump(isset($local));
}
clearInEval();
"#,
        r#"bool(false)
bool(false)
NULL
string(8) "restored"
bool(false)
bool(false)
bool(false)
bool(false)
string(8) "restored"
bool(false)
bool(false)
bool(false)
int(17)
string(8) "restored"
bool(false)
bool(false)
bool(false)
float(1.5)
string(8) "restored"
bool(false)
bool(false)
bool(false)
string(8) "xxxxxxxx"
string(8) "restored"
bool(false)
bool(false)
bool(false)
array(1) {
  [0]=>
  string(1) "a"
}
string(8) "restored"
bool(false)
before
destruct
bool(false)
bool(false)
string(6) "nested"
string(8) "restored"
bool(false)
after
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn variable_array_keys() {
    super::assert_php(
        super::shared::FUNCTIONS_VARIABLE_ARRAY_KEYS,
        r#"array(3) {
  [0]=>
  bool(true)
  [1]=>
  int(1)
  [2]=>
  int(1)
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  int(1)
  [2]=>
  int(1)
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  int(1)
  [2]=>
  int(1)
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  int(1)
  [2]=>
  int(1)
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(6) "absent"
  [2]=>
  NULL
}
array(3) {
  [0]=>
  bool(false)
  [1]=>
  string(6) "absent"
  [2]=>
  string(7) "missing"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  array(1) {
    [0]=>
    int(3)
  }
  [2]=>
  array(1) {
    [0]=>
    int(3)
  }
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(7) "leading"
  [2]=>
  string(7) "leading"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(3) "int"
  [2]=>
  string(3) "int"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(3) "int"
  [2]=>
  string(3) "int"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(8) "negative"
  [2]=>
  string(8) "negative"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(8) "negative"
  [2]=>
  string(8) "negative"
}
array(3) {
  [0]=>
  bool(false)
  [1]=>
  string(6) "absent"
  [2]=>
  string(7) "missing"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  string(7) "updated"
  [2]=>
  string(7) "updated"
}
array(3) {
  [0]=>
  bool(true)
  [1]=>
  int(1)
  [2]=>
  int(1)
}
6669727374
6e657874
610062
3037
37
2d33
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn variadic_arg_error_names() {
    super::assert_php(
        r#"<?php
// the variadic parameter has no arg_info, so its arguments never carry a
// "($name)" suffix (execute_API.c:643)
try { array_diff([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_merge(2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_replace([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_map(null, [], 1); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_map(null, 1); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

function f(array ...$a) {}
try { f([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
function g(array $x, array ...$a) {}
try { g([1], 2); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// a named arg that misses every parameter is the variadic, arg #num_args+1
function h(&...$a) {}
try { h(1); } catch (Error $e) { echo $e->getMessage(), "\n"; }
function w(array $a, &...$b) {}
try { w(b: 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { w(a: [1], c: 2); } catch (Error $e) { echo $e->getMessage(), "\n"; }

function v(&...$x) {}
call_user_func('v', 1);
call_user_func_array('v', [1]);
"#,
        r#"array_diff(): Argument #2 must be of type array, int given
array_merge(): Argument #1 must be of type array, int given
array_replace(): Argument #2 must be of type array, int given
array_map(): Argument #3 must be of type array, int given
array_map(): Argument #2 ($array) must be of type array, int given
f(): Argument #2 must be of type array, int given, called in /case.php on line 11
g(): Argument #2 must be of type array, int given, called in /case.php on line 13
h(): Argument #1 could not be passed by reference
w(): Argument #2 could not be passed by reference
w(): Argument #2 could not be passed by reference

Warning: v(): Argument #1 must be passed by reference, value given in /case.php on line 23

Warning: v(): Argument #1 must be passed by reference, value given in /case.php on line 24
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn variadic_storage() {
    super::assert_php(
        super::shared::FUNCTIONS_VARIADIC_STORAGE,
        r#"array(5) {
  [0]=>
  array(0) {
  }
  [1]=>
  array(0) {
  }
  [2]=>
  array(0) {
  }
  [3]=>
  array(1) {
    [0]=>
    string(7) "changed"
  }
  [4]=>
  int(0)
}
array(5) {
  [0]=>
  array(5) {
    [0]=>
    int(7)
    [1]=>
    string(3) "str"
    [2]=>
    NULL
    [3]=>
    bool(false)
    [4]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
  }
  [1]=>
  array(5) {
    [0]=>
    int(7)
    [1]=>
    string(3) "str"
    [2]=>
    NULL
    [3]=>
    bool(false)
    [4]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
  }
  [2]=>
  array(5) {
    [0]=>
    int(7)
    [1]=>
    string(3) "str"
    [2]=>
    NULL
    [3]=>
    bool(false)
    [4]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
  }
  [3]=>
  array(5) {
    [0]=>
    string(7) "changed"
    [1]=>
    string(3) "str"
    [2]=>
    NULL
    [3]=>
    bool(false)
    [4]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
  }
  [4]=>
  int(5)
}
int(7)
array(3) {
  [0]=>
  int(11)
  [1]=>
  array(6) {
    [0]=>
    int(7)
    [1]=>
    string(3) "str"
    [2]=>
    NULL
    [3]=>
    bool(false)
    [4]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
    [5]=>
    string(5) "added"
  }
  [2]=>
  array(6) {
    [0]=>
    int(11)
    [1]=>
    int(7)
    [2]=>
    string(3) "str"
    [3]=>
    NULL
    [4]=>
    bool(false)
    [5]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
  }
}
array(2) {
  [0]=>
  array(5) {
    [0]=>
    &int(10)
    [1]=>
    &string(3) "str"
    [2]=>
    &NULL
    [3]=>
    &bool(false)
    [4]=>
    &array(1) {
      [0]=>
      string(6) "nested"
    }
  }
  [1]=>
  array(5) {
    [0]=>
    int(10)
    [1]=>
    string(3) "str"
    [2]=>
    NULL
    [3]=>
    bool(false)
    [4]=>
    array(1) {
      [0]=>
      string(6) "nested"
    }
  }
}
int(10)
array(5) {
  [0]=>
  array(4) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(3)
    ["label"]=>
    int(4)
  }
  [1]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(3)
  }
  [2]=>
  array(4) {
    [0]=>
    int(1)
    [1]=>
    int(2)
    [2]=>
    int(3)
    ["label"]=>
    int(4)
  }
  [3]=>
  array(4) {
    [0]=>
    string(7) "changed"
    [1]=>
    int(2)
    [2]=>
    int(3)
    ["label"]=>
    int(4)
  }
  [4]=>
  int(3)
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    int(42)
    [1]=>
    int(5)
  }
  [1]=>
  array(2) {
    [0]=>
    int(42)
    [1]=>
    int(5)
  }
  [2]=>
  array(2) {
    [0]=>
    int(42)
    [1]=>
    int(5)
  }
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    int(9)
    ["label"]=>
    int(11)
  }
  [1]=>
  array(1) {
    [0]=>
    int(9)
  }
  [2]=>
  array(2) {
    [0]=>
    int(9)
    ["label"]=>
    int(11)
  }
}
integerTail(): Argument #3 must be of type int, array given
integerTail(): Argument #3 must be of type int, array given
bool(true)
bool(true)
bool(true)
string(7) "changed"
int(1)
bool(true)
bool(true)
bool(true)
string(7) "changed"
int(8)
bool(true)
bool(true)
bool(true)
string(7) "changed"
int(32)
bool(true)
bool(true)
bool(true)
string(7) "changed"
int(255)
bool(true)
bool(true)
bool(true)
string(7) "changed"
int(256)
bool(true)
bool(true)
bool(true)
string(7) "changed"
int(513)
bool(true)
bool(true)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn variadics() {
    super::assert_php(
        r#"<?php
// declaration-side variadics
function v(...$args) { return count($args) . ":" . implode(",", $args); }
echo v(1, 2, 3), "\n";
echo v(), "\n";
function w($a, $b = "B", ...$rest) { return "$a$b:" . count($rest) . ":" . implode("-", $rest); }
echo w("x", "y", 1, 2), "\n";
echo w("x"), "\n";
// methods with variadics
class C {
    static function s($first, ...$more) { return $first . "|" . implode(",", $more); }
    function m(...$all) { return implode("+", $all); }
}
echo C::s("a", "b", "c"), "\n";
echo (new C())->m(1, 2), "\n";
// call-site spread
echo v(...[7, 8]), "\n";
echo w(...["p", "q", 9, 10]), "\n";
echo C::s(...["first", "x", "y"]), "\n";
// spread + named args mixed
function g($a, $b, $c) { return "$a$b$c"; }
echo g(...[1, 2], c: 3), "\n";
// variadic closure
$cl = function (...$xs) { return array_sum($xs); };
echo $cl(1, 2, 3), "\n";
// call_user_func_array with variadic target
echo call_user_func_array('v', [4, 5]), "\n";
"#,
        b"3:1,2,3\n0:\nxy:2:1-2\nxB:0:\na|b,c\n1+2\n2:7,8\npq:2:9-10\nfirst|x,y\n123\n6\n2:4,5\n",
        0,
    );
}

#[test]
fn verified_return_sources() {
    super::assert_php(
        super::shared::FUNCTIONS_VERIFIED_RETURN_SOURCES,
        r#"release a0
b0 literal
release b0
release array0
finally
int(88)
int(0)
array(1) {
  [0]=>
  int(0)
}
int(8)
int(0)
int(12)
int(9)
int(10)
receiveValues(): Argument #3 ($c) must be of type string, array given, called in /case.php on line 45
asInteger(): Return value must be of type int, array returned
release a1
b1 literal
release b1
release array1
finally
int(88)
int(1)
array(1) {
  [0]=>
  int(1)
}
int(9)
int(1)
int(12)
int(9)
int(10)
receiveValues(): Argument #3 ($c) must be of type string, array given, called in /case.php on line 45
asInteger(): Return value must be of type int, array returned
release a2
b2 literal
release b2
release array2
finally
int(88)
int(2)
array(1) {
  [0]=>
  int(2)
}
int(10)
int(2)
int(12)
int(9)
int(10)
receiveValues(): Argument #3 ($c) must be of type string, array given, called in /case.php on line 45
asInteger(): Return value must be of type int, array returned
release a3
b3 literal
release b3
release array3
finally
int(88)
int(3)
array(1) {
  [0]=>
  int(3)
}
int(11)
int(3)
int(12)
int(9)
int(10)
receiveValues(): Argument #3 ($c) must be of type string, array given, called in /case.php on line 45
asInteger(): Return value must be of type int, array returned
int(12)
int(23)
checkedResult(): Return value must be of type int, array returned
int(45)
int(42)
int(43)
release discard
keep
release keep
"#.as_bytes(),
        0,
    );
}

#[test]
fn wide_positional_args() {
    super::assert_php(
        super::shared::FUNCTIONS_WIDE_POSITIONAL_ARGS,
        r#"array(3) {
  [0]=>
  int(1)
  [1]=>
  int(73)
  [2]=>
  int(254)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(42)
  [2]=>
  int(255)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(91)
  [2]=>
  int(255)
}
array(2) {
  [0]=>
  int(43)
  [1]=>
  int(255)
}
int(43)
string(2) "42"
int(2)
array(2) {
  [0]=>
  int(53)
  [1]=>
  int(50)
}
array(4) {
  [0]=>
  int(255)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(255)
}
array(4) {
  [0]=>
  int(255)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(255)
}
int(99)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(73)
  [2]=>
  int(255)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(42)
  [2]=>
  int(256)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(91)
  [2]=>
  int(256)
}
array(2) {
  [0]=>
  int(43)
  [1]=>
  int(256)
}
int(43)
string(2) "42"
int(2)
array(2) {
  [0]=>
  int(53)
  [1]=>
  int(50)
}
array(4) {
  [0]=>
  int(256)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(256)
}
array(4) {
  [0]=>
  int(256)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(256)
}
int(99)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(73)
  [2]=>
  int(256)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(42)
  [2]=>
  int(257)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(91)
  [2]=>
  int(257)
}
array(2) {
  [0]=>
  int(43)
  [1]=>
  int(257)
}
int(43)
string(2) "42"
int(2)
array(2) {
  [0]=>
  int(53)
  [1]=>
  int(50)
}
array(4) {
  [0]=>
  int(257)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(257)
}
array(4) {
  [0]=>
  int(257)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(257)
}
int(99)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(73)
  [2]=>
  int(257)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(42)
  [2]=>
  int(258)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(91)
  [2]=>
  int(258)
}
array(2) {
  [0]=>
  int(43)
  [1]=>
  int(258)
}
int(43)
string(2) "42"
int(2)
array(2) {
  [0]=>
  int(53)
  [1]=>
  int(50)
}
array(4) {
  [0]=>
  int(258)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(258)
}
array(4) {
  [0]=>
  int(258)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(258)
}
int(99)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(73)
  [2]=>
  int(512)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(42)
  [2]=>
  int(513)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(91)
  [2]=>
  int(513)
}
array(2) {
  [0]=>
  int(43)
  [1]=>
  int(513)
}
int(43)
string(2) "42"
int(2)
array(2) {
  [0]=>
  int(53)
  [1]=>
  int(50)
}
array(4) {
  [0]=>
  int(513)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(513)
}
array(4) {
  [0]=>
  int(513)
  [1]=>
  int(1)
  [2]=>
  int(99)
  [3]=>
  int(513)
}
int(99)
"#
        .as_bytes(),
        0,
    );
}
