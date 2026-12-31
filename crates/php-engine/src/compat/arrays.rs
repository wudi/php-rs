#[test]
fn append_and_unpack() {
    super::assert_php(
        super::shared::ARRAYS_APPEND_AND_UNPACK,
        r#"array(5) {
  [0]=>
  string(5) "start"
  [1]=>
  &int(11)
  [2]=>
  int(8)
  [3]=>
  int(2)
  [4]=>
  string(3) "end"
}
array(7) {
  ["value"]=>
  &int(11)
  [0]=>
  string(4) "nine"
  ["09"]=>
  int(9)
  [1]=>
  &int(11)
  [2]=>
  &int(11)
  [3]=>
  int(8)
  [4]=>
  int(2)
}
bool(true)
int(12)
int(12)
int(12)
int(12)
array(4) {
  ["value"]=>
  int(3)
  [0]=>
  string(4) "nine"
  ["09"]=>
  int(9)
  [1]=>
  &int(12)
}
array(0) {
}
array(1) {
  [0]=>
  string(1) "x"
}
array(4) {
  [5]=>
  int(0)
  [6]=>
  &int(12)
  [7]=>
  int(8)
  [8]=>
  int(2)
}
int(120)
bool(true)
array(1) {
  [0]=>
  int(0)
}
int(122)
int(120)
int(99)
int(100)
Cannot add element to the array as the next element is already occupied
Cannot add element to the array as the next element is already occupied
array(1) {
  [9223372036854775807]=>
  int(42)
}
array(2) {
  ["first"]=>
  string(5) "first"
  [0]=>
  string(6) "second"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_change_key_case() {
    super::assert_php(
        r#"<?php
// array_change_key_case: integer keys are kept, string keys are folded with
// ASCII case conversion (string_tolower/toupper, array.c:4981).
var_dump(array_change_key_case(['AB' => 1, 5 => 2, 'Cd' => 3]));
var_dump(array_change_key_case(['AB' => 1, 'ab' => 2], CASE_UPPER));
var_dump(array_change_key_case(['ONE' => 1, 'one' => 3, 'One' => 4]));
var_dump(array_change_key_case([], CASE_UPPER));
"#,
        r#"array(3) {
  ["ab"]=>
  int(1)
  [5]=>
  int(2)
  ["cd"]=>
  int(3)
}
array(1) {
  ["AB"]=>
  int(2)
}
array(1) {
  ["one"]=>
  int(4)
}
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_combine_stringified_keys() {
    super::assert_php(
        r#"<?php
// array_combine keys: only an int zval is used as-is; every other key is
// stringified (no null-offset deprecation) and then re-keyed through the
// symtable (array.c:7197).
class classA
{
    public function __toString(): string
    {
        return "Class A object";
    }
}
var_dump(array_combine([new classA(), true, null, 1.1, "2"], ['a', 'b', 'c', 'd', 'e']));
var_dump(array_combine([], []));
var_dump(array_combine([1], [2]));
"#,
        r#"array(5) {
  ["Class A object"]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [""]=>
  string(1) "c"
  ["1.1"]=>
  string(1) "d"
  [2]=>
  string(1) "e"
}
array(0) {
}
array(1) {
  [1]=>
  int(2)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_diff_key_ref_value() {
    super::assert_php(
        r#"<?php
// a reference whose only holder is the source array is unwrapped into the
// result, so the copy is a plain value (array.c:5207)
$a = array_flip([1, 6, 2]);
foreach ($a as $k => &$el) {
    $el = $k * 2;
}
var_dump(array_diff_key($a, [1 => 1]));
var_dump(array_diff($a, [1]));
var_dump(array_intersect_key($a, $a));
"#,
        r#"array(2) {
  [6]=>
  int(12)
  [2]=>
  &int(4)
}
array(3) {
  [1]=>
  int(2)
  [6]=>
  int(12)
  [2]=>
  &int(4)
}
array(3) {
  [1]=>
  int(2)
  [6]=>
  int(12)
  [2]=>
  &int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_key_exists_key_types() {
    super::assert_php(
        r#"<?php
// array_key_exists dispatches on the key type itself: a resource warns and
// uses its id, everything else goes through the normal offset conversion
// (array.c:7059).
$a = [1, 2];
foreach ([[1], new stdClass, null, 1.5, true, false, '1', 1] as $k) {
    try {
        var_dump(array_key_exists($k, $a));
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
$f = fopen('php://memory', 'r');
var_dump(array_key_exists($f, []));
"#,
        r#"TypeError: Cannot access offset of type array on array
TypeError: Cannot access offset of type stdClass on array

Deprecated: Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead in /case.php on line 8
bool(false)

Deprecated: Implicit conversion from float 1.5 to int loses precision in /case.php on line 8
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)

Warning: Resource ID#5 used as offset, casting to integer (5) in /case.php on line 14
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn array_key_exists_opcode() {
    super::assert_php(
        super::shared::ARRAYS_ARRAY_KEY_EXISTS_OPCODE,
        r#"bool(true)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
2:Undefined variable $undefinedKey
bool(true)
8192:Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
bool(true)
2:Undefined variable $undefinedKey
2:Undefined variable $undefinedSubject
array_key_exists(): Argument #2 ($array) must be of type array, null given:0
Cannot access offset of type array on array:0
bool(true)
bool(false)
string(7) "handled"
bool(true)
bool(false)
array
key
Cannot access offset of type ArrayKeyTemporary on array
string(9) "namespace"
bool(true)
array(2) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
}
array(2) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
}
array(2) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
}
array(2) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
}
array(2) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
}
array(2) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
}
array(2) {
  [0]=>
  bool(false)
  [1]=>
  bool(false)
}
array_key_exists(): Argument #1 ($key) must be a valid array offset type
Cannot access offset of type array on array
array_key_exists(): Argument #1 ($key) must be a valid array offset type
array_key_exists(): Argument #1 ($key) must be a valid array offset type
array_key_exists(): Argument #1 ($key) must be a valid array offset type
key_exists(): Argument #1 ($key) must be a valid array offset type
key_exists(): Argument #1 ($key) must be a valid array offset type
array_key_exists(): Argument #1 ($key) must be a valid array offset type
Cannot access offset of type stdClass on array
array_key_exists(): Argument #1 ($key) must be a valid array offset type
array_key_exists(): Argument #1 ($key) must be a valid array offset type
array_key_exists(): Argument #1 ($key) must be a valid array offset type
key_exists(): Argument #1 ($key) must be a valid array offset type
key_exists(): Argument #1 ($key) must be a valid array offset type
"#.as_bytes(),
        0,
    );
}

#[test]
fn array_pop_shift_self_ref() {
    super::assert_php(
        r#"<?php
// the popped element can reference the array itself; unwrapping it must not
// happen while the array is mutably borrowed
$input[] = &$input;
var_dump(array_pop($input), $input);
$new_array = array(&$new_array, 1, 'two');
var_dump(array_shift($new_array), $new_array);
$new_array2 = array(&$new_array2, 2 => 1, 300 => 'two');
var_dump(array_shift($new_array2), $new_array2);
"#,
        r#"array(0) {
}
array(0) {
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "two"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "two"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "two"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "two"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_set_index() {
    super::assert_php(
        super::shared::ARRAYS_ARRAY_SET_INDEX,
        r#"613a363a7b693a39393b693a303b693a2d313b733a323a222d30223b693a3130303b623a303b693a3130333b623a313b693a3130353b733a323a223031223b693a3130373b733a343a22312e3030223b7d
613a353a7b693a39393b693a303b733a353a226669727374223b733a313a2230223b693a2d313b733a323a222d30223b733a343a227a65726f223b643a303b693a3130373b733a343a22312e3030223b7d
613a373a7b693a303b733a333a22610062223b693a313b733a333a22610063223b693a333b733a313a2261223b693a343b733a313a2241223b693a353b733a313a22ff223b693a363b733a313a2200223b693a373b733a303a22223b7d
613a303a7b7d
613a38353a7b693a303b693a303b693a313b693a313b693a323b693a323b693a333b693a333b693a343b693a343b693a353b693a353b693a363b693a363b693a373b693a373b693a383b693a383b693a393b693a393b693a31303b693a31303b693a31313b693a31313b693a31323b693a31323b693a31333b693a31333b693a31343b693a31343b693a31353b693a31353b693a31363b693a31363b693a31373b693a31373b693a31383b693a31383b693a31393b693a31393b693a32303b693a32303b693a32313b693a32313b693a32323b693a32323b693a32333b693a32333b693a32343b693a32343b693a32353b693a32353b693a32363b693a32363b693a32373b693a32373b693a32383b693a32383b693a32393b693a32393b693a33303b693a33303b693a33313b693a33313b693a33323b693a33323b693a33333b693a33333b693a33343b693a33343b693a33353b693a33353b693a33363b693a33363b693a33373b693a33373b693a33383b693a33383b693a33393b693a33393b693a34303b693a34303b693a34313b693a34313b693a34323b693a34323b693a34333b693a34333b693a34343b693a34343b693a34353b693a34353b693a34363b693a34363b693a34373b693a34373b693a34383b693a34383b693a34393b693a34393b693a35303b693a35303b693a35313b693a35313b693a35323b693a35323b693a35333b693a35333b693a35343b693a35343b693a35353b693a35353b693a35363b693a35363b693a35373b693a35373b693a35383b693a35383b693a35393b693a35393b693a36303b693a36303b693a36313b693a36313b693a36323b693a36323b693a36333b693a36333b693a36343b693a36343b693a36353b693a36353b693a36363b693a36363b693a36373b693a36373b693a36383b693a36383b693a36393b693a36393b693a37303b693a37303b693a37313b693a37313b693a37323b693a37323b693a37333b693a37333b693a37343b693a37343b693a37353b693a37353b693a37363b693a37363b693a37373b693a37373b693a37383b693a37383b693a37393b693a37393b693a38303b693a38303b693a38323b733a323a222d30223b693a38333b623a303b693a38383b733a323a223031223b693a39303b733a343a22312e3030223b7d
613a38353a7b693a303b693a303b693a323b693a323b693a333b693a333b693a343b693a343b693a353b693a353b693a363b693a363b693a373b693a373b693a383b693a383b693a393b693a393b693a31303b693a31303b693a31313b693a31313b693a31323b693a31323b693a31333b693a31333b693a31343b693a31343b693a31353b693a31353b693a31363b693a31363b693a31373b693a31373b693a31383b693a31383b693a31393b693a31393b693a32303b693a32303b693a32313b693a32313b693a32323b693a32323b693a32333b693a32333b693a32343b693a32343b693a32353b693a32353b693a32363b693a32363b693a32373b693a32373b693a32383b693a32383b693a32393b693a32393b693a33303b693a33303b693a33313b693a33313b693a33323b693a33323b693a33333b693a33333b693a33343b693a33343b693a33353b693a33353b693a33363b693a33363b693a33373b693a33373b693a33383b693a33383b693a33393b693a33393b693a34303b693a34303b693a34313b693a34313b693a34323b693a34323b693a34333b693a34333b693a34343b693a34343b693a34353b693a34353b693a34363b693a34363b693a34373b693a34373b693a34383b693a34383b693a34393b693a34393b693a35303b693a35303b693a35313b693a35313b693a35323b693a35323b693a35333b693a35333b693a35343b693a35343b693a35353b693a35353b693a35363b693a35363b693a35373b693a35373b693a35383b693a35383b693a35393b693a35393b693a36303b693a36303b693a36313b693a36313b693a36323b693a36323b693a36333b693a36333b693a36343b693a36343b693a36353b693a36353b693a36363b693a36363b693a36373b693a36373b693a36383b693a36383b693a36393b693a36393b693a37303b693a37303b693a37313b693a37313b693a37323b693a37323b693a37333b693a37333b693a37343b693a37343b693a37353b693a37353b693a37363b693a37363b693a37373b693a37373b693a37383b693a37383b693a37393b693a37393b693a38303b693a38303b693a38313b693a303b733a353a226669727374223b733a313a2230223b693a38323b733a323a222d30223b733a343a227a65726f223b643a303b693a39303b733a343a22312e3030223b7d
{"0":9223372036854775807,"1":9223372036854775806,"2":-9223372036854775808,"3":0,"4":-1,"k1":1,"k2":2,"k3":3,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k20":20,"k21":21,"k22":22,"k23":23,"k24":24,"k25":25,"k26":26,"k27":27,"k28":28,"k29":29,"k30":30,"k31":31,"k32":32,"k33":33,"k34":34,"k35":35,"k36":36,"k37":37,"k38":38,"k39":39,"k40":40,"k41":41,"k42":42,"k43":43,"k44":44,"k45":45,"k46":46,"k51":4}
{"0":9223372036854775807,"1":9223372036854775806,"2":-9223372036854775808,"3":0,"4":-1,"k1":1,"k2":2,"k3":3,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k20":20,"k21":21,"k22":22,"k23":23,"k24":24,"k25":25,"k26":26,"k27":27,"k28":28,"k29":29,"k30":30,"k31":31,"k32":32,"k33":33,"k34":34,"k35":35,"k36":36,"k37":37,"k38":38,"k39":39,"k40":40,"k41":41,"k42":42,"k43":43,"k44":44,"k45":45,"k46":46,"k51":4}
{"0":9223372036854775807,"1":9223372036854775806,"2":-9223372036854775808,"3":0,"4":-1,"k1":1,"k2":2,"k3":3,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k20":20,"k21":21,"k22":22,"k23":23,"k24":24,"k25":25,"k26":26,"k27":27,"k28":28,"k29":29,"k30":30,"k31":31,"k32":32,"k33":33,"k34":34,"k35":35,"k36":36,"k37":37,"k38":38,"k39":39,"k40":40,"k41":41,"k42":42,"k43":43,"k44":44,"k45":45,"k46":46,"k51":4}
{"0":9223372036854775807,"1":9223372036854775806,"2":-9223372036854775808,"3":0,"4":-1,"k1":1,"k2":2,"k3":3,"k5":5,"k6":6,"k7":7,"k8":8,"k9":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k20":20,"k21":21,"k22":22,"k23":23,"k24":24,"k25":25,"k26":26,"k27":27,"k28":28,"k29":29,"k30":30,"k31":31,"k32":32,"k33":33,"k34":34,"k35":35,"k36":36,"k37":37,"k38":38,"k39":39,"k40":40,"k41":41,"k42":42,"k43":43,"k44":44,"k45":45,"k46":46,"k51":4,"6":"04","8":"1e1"}
int(300)
int(300)
bool(false)
a
b
array(1) {
  [0]=>
  int(0)
}
b
a
array(0) {
}
a
b
array(0) {
}
a
b
c
stop
b
c
stop
array(1) {
  [0]=>
  string(4) "only"
}
array(2) {
  [0]=>
  string(1) "X"
  [2]=>
  string(1) "Y"
}
[0,2,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128,129,130,131,132,133,134,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,154,155,156,157,158,159,160,161,162,163,164,165,166,167,168,169,170,171,172,173,174,175,176,177,178,179,180,181,182,183,184,185,186,187,188,189,190,191,192,193,194,195,196,197,198,199,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,230,231,232,233,234,235,236,237,238,239,240,241,242,243,244,245,246,247,248,249,250,251,252,253,254,255]
{"0":1,"1":2,"2":3,"10":4}
{"0":1,"1":2,"2":3,"10":4}
[1,2,3,4]
{"0":1,"1":2,"2":3,"10":4}
x
x
x
y
x
Y
Z
x
A
x
x
b
x
b
x
X
b
x
x
y
a
x
x
a
x
A
x
Y
Y
x
Y
x
Y
Y
Y
Y
Y
y
y
X
Y
X
Y
X
Y
X
y
Y
Y
Z
Z
y
y
y
Y
y
x
A
x
A
A
A
x
b
A
b
x
b
b
b
x
b
b
b
x
a
b
a
A
a
b
a
x
a
b
a
a
a
b
a
A
A
A
a
A
a
A
b
b
b
b
b
b
x
x
x
x
X
x
Y
Y
Y
Y
Y
Y
y
y
Y
Y
y
Y
Z
[0,1,2,3,15]
x
x
x
y
x
Y
x
b
x
b
x
X
x
y
Z
x
x
a
x
A
x
Y
x
Y
x
Y
x
a
x
b
x
A
y
y
x
A
x
Y
A
Y
x
b
Y
b
x
b
b
b
x
X
b
X
b
X
Y
X
A
X
x
Z
b
Z
X
Z
Y
Z
x
a
b
a
Y
a
Z
a
x
A
b
A
Z
A
X
A
A
A
x
Y
b
Y
Z
Y
X
Y
Y
Y
x
Y
b
Y
Z
Y
Y
Y
Y
Y
x
Y
b
Y
Z
Y
Y
Y
Y
Y
x
a
b
a
Z
a
a
a
x
b
b
b
b
b
A
A
A
X
X
Y
Y
Y
Y
Y
Y
Y
Y
Z
Z
a
a
a
a
b
b
b
b
b
b
x
x
x
x
y
y
y
[0,1,2,3,5,6,7,15]
xxxyxYxbxbxXxyZxxaxAxYxYxYxaxbxAyyxAxYAYxbYbxbbbxXbXbXYXAXxZbZXZYZxabaYaZaxAbAZAXAAAxYbYZYXYYYxYbYZYYYYYxYbYZYYYYYxabaZaaaxbbbbb
AAXYYYYZaabbbxxyy
"#.as_bytes(),
        0,
    );
}

#[test]
fn array_slice_length_overflow() {
    super::assert_php(
        r#"<?php
// a huge length is compared as unsigned offset+length, so it clamps to the
// end instead of overflowing (array.c:3990)
$input = ['a' => 1, 'b' => 2, 'c' => 3, 'd' => 4];
var_dump(array_slice($input, 1, PHP_INT_MAX));
var_dump(array_slice($input, 0, PHP_INT_MAX, true));
var_dump(array_slice($input, -PHP_INT_MAX, PHP_INT_MAX));
var_dump(array_slice($input, 1, -PHP_INT_MAX));
var_dump(array_slice($input, 2, -1));
"#,
        r#"array(3) {
  ["b"]=>
  int(2)
  ["c"]=>
  int(3)
  ["d"]=>
  int(4)
}
array(4) {
  ["a"]=>
  int(1)
  ["b"]=>
  int(2)
  ["c"]=>
  int(3)
  ["d"]=>
  int(4)
}
array(4) {
  ["a"]=>
  int(1)
  ["b"]=>
  int(2)
  ["c"]=>
  int(3)
  ["d"]=>
  int(4)
}
array(0) {
}
array(1) {
  ["c"]=>
  int(3)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_sum_unsupported_types() {
    super::assert_php(
        r#"<?php
// php_array_binop clears the operator's exception and backs a non-numeric
// string out with 0 and a resource with its id; an object is cast to a number
// or warned about by class name (array.c:6510).
class S
{
    public function __toString(): string
    {
        return "7";
    }
}
foreach ([['5abc'], ['abc'], ['5'], [''], [true], [null], [[1]], [new stdClass], [new S]] as $case) {
    var_dump(array_sum($case));
    var_dump(array_product($case));
}
var_dump(array_sum([]), array_product([]));
"#,
        r#"
Warning: A non-numeric value encountered in /case.php on line 13
int(5)

Warning: A non-numeric value encountered in /case.php on line 14
int(5)

Warning: array_sum(): Addition is not supported on type string in /case.php on line 13
int(0)

Warning: array_product(): Multiplication is not supported on type string in /case.php on line 14
int(0)
int(5)
int(5)

Warning: array_sum(): Addition is not supported on type string in /case.php on line 13
int(0)

Warning: array_product(): Multiplication is not supported on type string in /case.php on line 14
int(0)
int(1)
int(1)
int(0)
int(0)

Warning: array_sum(): Addition is not supported on type array in /case.php on line 13
int(0)

Warning: array_product(): Multiplication is not supported on type array in /case.php on line 14
int(1)

Warning: array_sum(): Addition is not supported on type stdClass in /case.php on line 13
int(0)

Warning: array_product(): Multiplication is not supported on type stdClass in /case.php on line 14
int(1)

Warning: array_sum(): Addition is not supported on type S in /case.php on line 13
int(0)

Warning: array_product(): Multiplication is not supported on type S in /case.php on line 14
int(1)
int(0)
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_walk_objects() {
    super::assert_php(
        r#"<?php
// array_walk() accepts array|object (Z_PARAM_ARRAY_OR_OBJECT_EX, array.c:1599)
class C
{
    public $pub = 1;
    protected $prot = 2;
    private $priv = 3;
}
$o = new C;
$o->dyn = 4;
array_walk($o, function (&$v, $k) { echo bin2hex($k), "=$v\n"; $v = 9; });
var_dump($o);

// stdClass keys stay strings even when numeric
$st = new stdClass;
$st->{'1'} = 'a';
array_walk($st, function (&$v, $k) { var_dump($k); });
array_walk_recursive($st, function (&$v, $k) { var_dump($k); });

try { array_walk("abc", 'trim'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_walk_recursive(1, 'trim'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// a temporary in the by-ref position is a Notice, not an Error
// (SEND_VAR_NO_REF, vm_def.h:4988)
array_walk(new C, 'trim');
echo "done\n";

// a callback that replaces the array continues on the new table
$a = [1, 2, 3];
array_walk($a, function ($v, $k) {
    echo "$k=>$v\n";
    if ($v == 2) {
        $GLOBALS['a'] = [4, 5];
    }
});
var_dump($a);

// removals shift the hash-iterator slot
$b = array_fill(0, 6, 1);
array_walk($b, function ($v, $k) use (&$b) {
    echo "$k\n";
    unset($b[$k], $b[$k + 1]);
});

// a self-referencing array recurses into an Error
$r = [1];
$r[] = &$r;
try {
    array_walk_recursive($r, function ($v, $k) { echo "$k\n"; });
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
"#,
        r#"
Deprecated: Creation of dynamic property C::$dyn is deprecated in /case.php on line 10
707562=1
002a0070726f74=2
00430070726976=3
64796e=4
object(C)#1 (4) {
  ["pub"]=>
  int(9)
  ["prot":protected]=>
  int(9)
  ["priv":"C":private]=>
  int(9)
  ["dyn"]=>
  int(9)
}
string(1) "1"
string(1) "1"

Fatal error: Uncaught Error: array_walk(): Argument #1 ($array) could not be passed by reference in /case.php:20
Stack trace:
#0 {main}
  thrown in /case.php on line 20
"#.as_bytes(),
        255,
    );
}

#[test]
fn array_walk_recursive_shared_tables() {
    super::assert_php(
        r#"<?php
// PHP guards the reference chain, not the array table pointer: sibling
// elements may share one table after copy-on-write and must not look like
// recursion (array.c:1567). WordPress's WP_Query cache-key args hit this.
$shared = ['a' => 1, 'b' => 2];
$args = ['x' => $shared, 'y' => $shared, 'z' => ['nested' => $shared]];
$n = 0;
array_walk_recursive($args, function (&$v, $k) use (&$n) { $n++; $v = $v * 2; });
echo "n=$n\n";
var_dump($args);

// A real by-ref self-reference IS recursion.
$self = ['a' => 1];
$self['me'] = &$self;
try {
    array_walk_recursive($self, function (&$v, $k) {});
    echo "no error\n";
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
"#,
        r#"n=6
array(3) {
  ["x"]=>
  array(2) {
    ["a"]=>
    int(2)
    ["b"]=>
    int(4)
  }
  ["y"]=>
  array(2) {
    ["a"]=>
    int(2)
    ["b"]=>
    int(4)
  }
  ["z"]=>
  array(1) {
    ["nested"]=>
    array(2) {
      ["a"]=>
      int(2)
      ["b"]=>
      int(4)
    }
  }
}
Error: Recursion detected
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn borrowed_dimension_read() {
    super::assert_php(
        super::shared::ARRAYS_BORROWED_DIMENSION_READ,
        r#"int(7)
bool(true)
bool(false)
int(7)
bool(true)
bool(false)
string(7) "missing"
bool(false)
bool(true)
string(7) "missing"
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
string(7) "missing"
bool(false)
bool(true)
int(7)
bool(true)
bool(false)
string(7) "missing"
bool(false)
bool(true)
string(7) "missing"
bool(false)
bool(true)
object(stdClass)#1 (0) {
}
bool(true)
bool(false)
string(1) "0"
bool(true)
bool(true)
drop other
selected hit
drop hit
drop hit
drop other
bool(true)
drop hit
drop other
bool(true)
drop hit
drop other
string(7) "missing"
2:Undefined array key "missing"
NULL
2:Undefined variable $undefinedKey
8192:Using null as an array offset is deprecated, use an empty string instead
string(7) "missing"
2:Undefined variable $undefinedKey
8192:Using null as an array offset is deprecated, use an empty string instead
bool(false)
string(7) "integer"
string(5) "array"
string(8) "negative"
string(7) "leading"
string(1) "c"
string(7) "missing"
2:Cannot use string as array
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn borrowed_key_predicates() {
    super::assert_php(
        super::shared::ARRAYS_BORROWED_KEY_PREDICATES,
        r#"array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(false)
  [1]=>
  bool(true)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  string(7) "missing"
  [5]=>
  int(2)
}
array(6) {
  [0]=>
  bool(true)
  [1]=>
  bool(false)
  [2]=>
  bool(true)
  [3]=>
  bool(true)
  [4]=>
  string(7) "present"
  [5]=>
  int(3)
}
array(6) {
  [0]=>
  bool(false)
  [1]=>
  bool(true)
  [2]=>
  bool(false)
  [3]=>
  bool(false)
  [4]=>
  string(7) "missing"
  [5]=>
  int(2)
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
2 Undefined variable $key
bool(false)
47 Cannot access offset of type array on array
bool(true)
47 array_key_exists(): Argument #2 ($array) must be of type array, null given
bool(true)
bool(true)
3 no
bool(true)
8192 Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
RuntimeException swapped
bool(true)
8192 Implicit conversion from float 1.25 to int loses precision
RuntimeException swapped
TypeError Cannot access offset of type array on array
bool(true)
array(1) {
  ["new"]=>
  int(1)
}
string(3) "new"
bool(false)
bool(true)
string(5) "local"
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn callback_frame_lifetime() {
    super::assert_php(
        super::shared::ARRAYS_CALLBACK_FRAME_LIFETIME,
        r#"array(3) {
  ["a"]=>
  int(1)
  ["b"]=>
  int(31)
  [11]=>
  int(4)
}
array(3) {
  [0]=>
  int(10)
  [1]=>
  int(310)
  [2]=>
  int(40)
}
int(33)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(31)
  [2]=>
  int(4)
}
array(3) {
  [0]=>
  int(10)
  [1]=>
  int(310)
  [2]=>
  int(40)
}
int(33)
array(2) {
  ["a"]=>
  int(2)
  [8]=>
  int(1)
}
array(1) {
  ["b"]=>
  int(5)
}
string(1) "b"
2 warnedFilter(): Argument #1 ($value) must be passed by reference, value given
int(3)
2 warnedFilter(): Argument #1 ($value) must be passed by reference, value given
int(3)
2 warnedFilter(): Argument #1 ($value) must be passed by reference, value given
int(3)
array(2) {
  ["a"]=>
  int(2)
  ["b"]=>
  int(5)
}
array(3) {
  ["a"]=>
  int(2)
  ["b"]=>
  int(5)
  [8]=>
  int(1)
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(10)
}
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(10)
}
array(2) {
  ["x"]=>
  int(6)
  ["y"]=>
  int(10)
}
array(2) {
  ["x"]=>
  int(42)
  ["y"]=>
  int(64)
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    int(3)
    [1]=>
    int(7)
  }
  [1]=>
  array(2) {
    [0]=>
    int(4)
    [1]=>
    int(7)
  }
}
array(1) {
  [0]=>
  array(2) {
    [0]=>
    int(2)
    [1]=>
    int(3)
  }
}
TypeError
ArgumentCountError
int(2)
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(10)
}
int(10)
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(10)
}
int(2)
array(2) {
  [0]=>
  int(2)
  [1]=>
  string(4) "name"
}
string(4) "name"
array(2) {
  [0]=>
  int(2)
  [1]=>
  string(4) "name"
}
int(2)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(17)
}
int(17)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(17)
}
array(2) {
  ["name"]=>
  int(2)
  [17]=>
  int(3)
}
int(2)
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(11)
}
int(11)
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(11)
}
int(2)
array(2) {
  [0]=>
  int(3)
  [1]=>
  string(3) "key"
}
string(3) "key"
array(2) {
  [0]=>
  int(3)
  [1]=>
  string(3) "key"
}
array(2) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    NULL
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    NULL
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    bool(false)
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    bool(false)
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    int(0)
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    int(0)
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    float(4.5)
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    float(4.5)
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    string(1) "x"
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    string(1) "x"
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    array(1) {
      [0]=>
      int(3)
    }
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    array(1) {
      [0]=>
      int(3)
    }
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    bool(true)
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    bool(true)
  }
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    int(-45)
  }
  [3]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    int(-45)
  }
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(40)
}
array(4) {
  [0]=>
  int(6)
  [1]=>
  int(2)
  [2]=>
  array(2) {
    [0]=>
    int(5)
    [1]=>
    int(39)
  }
  [3]=>
  array(2) {
    [0]=>
    int(5)
    [1]=>
    int(39)
  }
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(40)
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(40)
}
array(1) {
  [40]=>
  int(1)
}
string(3) "key"
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "key"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(3) "key"
}
array(1) {
  [0]=>
  string(6) "nested"
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  array(1) {
    [0]=>
    string(6) "nested"
  }
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  array(1) {
    [0]=>
    string(6) "nested"
  }
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
int(1)
bool(true)
caught stop
drop extra
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn callback_method_scope() {
    super::assert_php(
        super::shared::ARRAYS_CALLBACK_METHOD_SCOPE,
        r#"array(3) {
  [0]=>
  array(4) {
    [0]=>
    int(14)
    [1]=>
    int(1)
    [2]=>
    array(1) {
      [0]=>
      int(3)
    }
    [3]=>
    string(13) "DerivedMapper"
  }
  ["x"]=>
  array(4) {
    [0]=>
    int(18)
    [1]=>
    int(1)
    [2]=>
    array(1) {
      [0]=>
      int(7)
    }
    [3]=>
    string(13) "DerivedMapper"
  }
  [1]=>
  array(4) {
    [0]=>
    int(24)
    [1]=>
    int(1)
    [2]=>
    array(1) {
      [0]=>
      int(13)
    }
    [3]=>
    string(13) "DerivedMapper"
  }
}
array(3) {
  [0]=>
  array(4) {
    [0]=>
    int(14)
    [1]=>
    int(1)
    [2]=>
    array(1) {
      [0]=>
      int(3)
    }
    [3]=>
    string(13) "DerivedMapper"
  }
  ["x"]=>
  array(4) {
    [0]=>
    int(18)
    [1]=>
    int(1)
    [2]=>
    array(1) {
      [0]=>
      int(7)
    }
    [3]=>
    string(13) "DerivedMapper"
  }
  [1]=>
  array(4) {
    [0]=>
    int(24)
    [1]=>
    int(1)
    [2]=>
    array(1) {
      [0]=>
      int(13)
    }
    [3]=>
    string(13) "DerivedMapper"
  }
}
array(1) {
  [0]=>
  array(2) {
    [0]=>
    array(2) {
      [0]=>
      string(5) "trace"
      [1]=>
      string(9) "RowMapper"
    }
    [1]=>
    array(2) {
      [0]=>
      string(9) "array_map"
      [1]=>
      NULL
    }
  }
}
array(3) {
  [0]=>
  array(1) {
    [0]=>
    int(3)
  }
  ["x"]=>
  array(1) {
    [0]=>
    int(7)
  }
  [1]=>
  array(1) {
    [0]=>
    int(13)
  }
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    int(3)
    [1]=>
    int(1)
  }
  [1]=>
  array(2) {
    [0]=>
    int(7)
    [1]=>
    int(2)
  }
  [2]=>
  array(2) {
    [0]=>
    int(13)
    [1]=>
    NULL
  }
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    int(3)
    [1]=>
    array(1) {
      [0]=>
      int(4)
    }
  }
  [1]=>
  array(2) {
    [0]=>
    int(7)
    [1]=>
    array(1) {
      [0]=>
      int(5)
    }
  }
  [2]=>
  array(2) {
    [0]=>
    int(13)
    [1]=>
    array(1) {
      [0]=>
      NULL
    }
  }
}
array(3) {
  [0]=>
  array(2) {
    [0]=>
    string(4) "read"
    [1]=>
    array(1) {
      [0]=>
      int(3)
    }
  }
  ["x"]=>
  array(2) {
    [0]=>
    string(4) "read"
    [1]=>
    array(1) {
      [0]=>
      int(7)
    }
  }
  [1]=>
  array(2) {
    [0]=>
    string(4) "read"
    [1]=>
    array(1) {
      [0]=>
      int(13)
    }
  }
}
int(3)
int(7)
int(13)
stop
array(2) {
  [0]=>
  string(22) "{closure:/case.php:36}"
  [1]=>
  string(12) "array_reduce"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn callback_value_transfer() {
    super::assert_php(
        super::shared::ARRAYS_CALLBACK_VALUE_TRANSFER,
        r#"array(3) {
  [0]=>
  int(11)
  [1]=>
  int(22)
  [2]=>
  int(33)
}
array(3) {
  [0]=>
  array(3) {
    [0]=>
    int(1)
    [1]=>
    string(1) "a"
    [2]=>
    int(10)
  }
  [1]=>
  array(3) {
    [0]=>
    int(2)
    [1]=>
    NULL
    [2]=>
    int(20)
  }
  [2]=>
  array(3) {
    [0]=>
    int(3)
    [1]=>
    NULL
    [2]=>
    int(30)
  }
}
array(3) {
  [0]=>
  array(3) {
    [0]=>
    int(4)
    [1]=>
    int(10)
    [2]=>
    array(2) {
      [0]=>
      int(4)
      [1]=>
      int(10)
    }
  }
  [1]=>
  array(3) {
    [0]=>
    int(8)
    [1]=>
    int(20)
    [2]=>
    array(2) {
      [0]=>
      int(8)
      [1]=>
      int(20)
    }
  }
  [2]=>
  array(3) {
    [0]=>
    int(6)
    [1]=>
    int(30)
    [2]=>
    array(2) {
      [0]=>
      int(6)
      [1]=>
      int(30)
    }
  }
}
int(7)
array(3) {
  [0]=>
  array(2) {
    [0]=>
    &int(11)
    [1]=>
    string(1) "v"
  }
  [1]=>
  array(2) {
    [0]=>
    int(8)
    [1]=>
    NULL
  }
  [2]=>
  array(2) {
    [0]=>
    &int(11)
    [1]=>
    NULL
  }
}
2 {closure:/case.php:19}(): Argument #1 ($x) must be passed by reference, value given
2 {closure:/case.php:19}(): Argument #1 ($x) must be passed by reference, value given
2 {closure:/case.php:19}(): Argument #1 ($x) must be passed by reference, value given
array(3) {
  [0]=>
  int(2)
  [1]=>
  int(3)
  [2]=>
  int(4)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(3) "zip"
    [1]=>
    array(2) {
      [0]=>
      int(1)
      [1]=>
      int(3)
    }
  }
  [1]=>
  array(2) {
    [0]=>
    string(3) "zip"
    [1]=>
    array(2) {
      [0]=>
      int(2)
      [1]=>
      NULL
    }
  }
}
stop
array(2) {
  [0]=>
  array(1) {
    [0]=>
    int(2)
  }
  [1]=>
  array(1) {
    [0]=>
    int(4)
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn combine_flip_column() {
    super::assert_php(
        r#"<?php
print_r(array_combine(["a", "b"], [1, 2]));
print_r(array_flip(["x" => 1, "y" => 2]));
print_r(array_column([["id" => 1, "n" => "A"], ["id" => 2, "n" => "B"]], "n", "id"));
print_r(array_unique([1, 2, 2, 3, 1]));
print_r(array_diff([1, 2, 3, 4], [2, 4]));
print_r(array_intersect([1, 2, 3, 4], [2, 4, 6]));
print_r(array_chunk([1, 2, 3, 4, 5], 2));
print_r(array_chunk(["a" => 1, "b" => 2, "c" => 3], 2, true));
"#,
        r#"Array
(
    [a] => 1
    [b] => 2
)
Array
(
    [1] => x
    [2] => y
)
Array
(
    [1] => A
    [2] => B
)
Array
(
    [0] => 1
    [1] => 2
    [3] => 3
)
Array
(
    [0] => 1
    [2] => 3
)
Array
(
    [1] => 2
    [3] => 4
)
Array
(
    [0] => Array
        (
            [0] => 1
            [1] => 2
        )

    [1] => Array
        (
            [0] => 3
            [1] => 4
        )

    [2] => Array
        (
            [0] => 5
        )

)
Array
(
    [0] => Array
        (
            [a] => 1
            [b] => 2
        )

    [1] => Array
        (
            [c] => 3
        )

)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn destructuring() {
    super::assert_php(
        super::shared::ARRAYS_DESTRUCTURING,
        b"12\n34\n56\n12 34 \n911\n",
        0,
    );
}

#[test]
fn dimension_counter() {
    super::assert_php(
        super::shared::ARRAYS_DIMENSION_COUNTER,
        r#"array(7) {
  [0]=>
  int(3)
  [1]=>
  int(5)
  [2]=>
  int(5)
  [3]=>
  int(3)
  [4]=>
  array(1) {
    ["row"]=>
    array(2) {
      ["index"]=>
      int(3)
      ["flag"]=>
      bool(false)
    }
  }
  [5]=>
  array(2) {
    ["index"]=>
    int(5)
    ["flag"]=>
    bool(true)
  }
  [6]=>
  array(1) {
    ["row"]=>
    array(2) {
      ["index"]=>
      int(3)
      ["flag"]=>
      int(7)
    }
  }
}
array(7) {
  [0]=>
  int(-5)
  [1]=>
  int(-3)
  [2]=>
  int(-3)
  [3]=>
  int(-5)
  [4]=>
  array(1) {
    [0]=>
    array(2) {
      [1]=>
      int(-5)
      ["flag"]=>
      bool(false)
    }
  }
  [5]=>
  array(2) {
    [1]=>
    int(-3)
    ["flag"]=>
    bool(true)
  }
  [6]=>
  array(1) {
    [0]=>
    array(2) {
      [1]=>
      int(-5)
      ["flag"]=>
      int(7)
    }
  }
}
array(7) {
  [0]=>
  int(0)
  [1]=>
  int(2)
  [2]=>
  int(2)
  [3]=>
  int(0)
  [4]=>
  array(1) {
    [3]=>
    array(2) {
      ["01"]=>
      int(0)
      ["flag"]=>
      bool(false)
    }
  }
  [5]=>
  array(2) {
    ["01"]=>
    int(2)
    ["flag"]=>
    bool(true)
  }
  [6]=>
  array(1) {
    [3]=>
    array(2) {
      ["01"]=>
      int(0)
      ["flag"]=>
      int(7)
    }
  }
}
array(7) {
  [0]=>
  string(1) "5"
  [1]=>
  int(7)
  [2]=>
  int(7)
  [3]=>
  int(5)
  [4]=>
  array(1) {
    [-3]=>
    array(2) {
      [-4]=>
      string(1) "5"
      ["flag"]=>
      bool(false)
    }
  }
  [5]=>
  array(2) {
    [-4]=>
    int(7)
    ["flag"]=>
    bool(true)
  }
  [6]=>
  array(1) {
    [-3]=>
    array(2) {
      [-4]=>
      int(5)
      ["flag"]=>
      int(7)
    }
  }
}
array(7) {
  [0]=>
  int(9223372036854775807)
  [1]=>
  float(9.223372036854776E+18)
  [2]=>
  float(9.223372036854776E+18)
  [3]=>
  float(9.223372036854776E+18)
  [4]=>
  array(1) {
    ["row"]=>
    array(2) {
      ["index"]=>
      int(9223372036854775807)
      ["flag"]=>
      bool(false)
    }
  }
  [5]=>
  array(2) {
    ["index"]=>
    float(9.223372036854776E+18)
    ["flag"]=>
    bool(true)
  }
  [6]=>
  array(1) {
    ["row"]=>
    array(2) {
      ["index"]=>
      float(9.223372036854776E+18)
      ["flag"]=>
      int(7)
    }
  }
}
array(2) {
  [0]=>
  int(10)
  [2]=>
  int(29)
}
int(30)
int(10)
array(2) {
  ["n"]=>
  int(1)
  ["flag"]=>
  bool(true)
}
array(2) {
  ["n"]=>
  int(2)
  ["flag"]=>
  bool(false)
}
int(3)
bool(true)
array(1) {
  ["row"]=>
  &array(2) {
    ["n"]=>
    &int(2)
    ["flag"]=>
    &bool(true)
  }
}
Undefined array key "new"
Undefined array key "n"
array(1) {
  ["new"]=>
  array(1) {
    ["n"]=>
    int(2)
  }
}
Cannot increment a reference held by property CounterTarget::$value of type int past its maximal value
int(9223372036854775807)
int(8390656)
array(1) {
  [-2]=>
  array(3) {
    ["01"]=>
    int(4097)
    ["flag"]=>
    int(4096)
    ["other"]=>
    int(-4097)
  }
}
int(8390656)
array(1) {
  [-2]=>
  array(3) {
    [-5]=>
    int(4097)
    ["flag"]=>
    int(4096)
    ["other"]=>
    int(-4097)
  }
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn dimension_result_assignment() {
    super::assert_php(
        super::shared::ARRAYS_DIMENSION_RESULT_ASSIGNMENT,
        r#"int(31)
int(5)
int(5)
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [0]=>
  int(42)
}
string(7) "missing"
bool(false)
bool(true)
int(5)
bool(true)
bool(false)
string(7) "missing"
bool(false)
bool(true)
string(7) "missing"
bool(false)
bool(true)
string(7) "missing"
bool(false)
bool(true)
string(8) "negative"
string(5) "large"
string(5) "value"
string(1) "l"
drop
int(10)
array(1) {
  [0]=>
  int(11)
}
int(11)
array(1) {
  [0]=>
  int(11)
}
drop
drop
int(12)
array(1) {
  [0]=>
  int(13)
}
int(13)
array(1) {
  [0]=>
  int(13)
}
drop
array(1) {
  [0]=>
  int(14)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn extract_modes() {
    super::assert_php(
        r#"<?php
// extract()'s modes mirror php_extract_* in array.c:1860-2597: EXTR_SKIP and
// EXTR_IF_EXISTS skip existing names, the prefix modes prefix, EXTR_PREFIX_ALL
// drops an empty key, and the flag/prefix arguments are validated first.
$x = 1;
$arr = ['x' => 'seen', 'y' => 'why', '' => 'blank', 4 => 'four', 'bad name' => 'b'];
var_dump(extract($arr, EXTR_SKIP));
var_dump(extract($arr, EXTR_IF_EXISTS));
var_dump(extract($arr, EXTR_PREFIX_ALL, 'p'));
var_dump(extract($arr, EXTR_PREFIX_INVALID, 'p'));
var_dump(extract($arr, EXTR_PREFIX_SAME, 'p'));
var_dump($x, $p_y, $p_4, $p_bad_name);

try {
    extract($arr, 7);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    extract($arr, EXTR_PREFIX_ALL);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    extract($arr, EXTR_PREFIX_ALL, 'not valid');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"int(1)
int(2)
int(3)
int(4)
int(2)

Warning: Undefined variable $p_bad_name in /case.php on line 12
string(4) "seen"
string(3) "why"
string(4) "four"
NULL
extract(): Argument #2 ($flags) must be a valid extract type
extract(): Argument #3 ($prefix) is required when using this extract type
extract(): Argument #3 ($prefix) must be a valid identifier
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fill_and_merge_limits() {
    super::assert_php(
        r#"<?php
// array_fill: a count of 0 returns an empty array whatever $start is, and a
// table past HT_MAX_SIZE aborts before allocating (array.c:2809-2850,
// hash.c:123)
var_dump(array_fill(0, 0, true));
var_dump(array_fill(0.0, 0.0, 'x'));
var_dump(array_fill(-5, 3, 'x'));
var_dump(array_fill(5, 3, 'x'));

try {
    array_fill(0, 2147483647, 1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

// array_merge checks the total element count first (array.c:4346)
$power = 20;
$arr = range(0, 2 ** $power);
try {
    array_merge(...array_fill(0, 2 ** (32 - $power), $arr));
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
"#,
        r#"array(0) {
}
array(0) {
}
array(3) {
  [-5]=>
  string(1) "x"
  [-4]=>
  string(1) "x"
  [-3]=>
  string(1) "x"
}
array(3) {
  [5]=>
  string(1) "x"
  [6]=>
  string(1) "x"
  [7]=>
  string(1) "x"
}

Fatal error: Possible integer overflow in memory allocation (2147483647 * 32 + 32) in /case.php on line 11
Stack trace:
#0 /case.php(11): array_fill(0, 2147483647, 1)
#1 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn foreach_ref_cursor_mid_loop() {
    super::assert_php(
        r#"<?php
// A by-reference foreach cursor follows the *array variable*: a plain copy or
// an element unset mid-loop keeps its position in the same table, while
// array_splice swaps the table out and the cursor re-seeds from the new
// table's internal pointer (hash_iterator_pos_ex, php_splice).
$a = [1 => 1, 3 => 3];
foreach ($a as $k => &$v) {
    echo "a:$k\n";
    $a[0] = 0;
    unset($a[0]);
}
unset($v);

$b = [1, 2, 3];
foreach ($b as $k => &$v) {
    echo "b:$k=$v\n";
    $copy = $b;
}
unset($v);

$c = [1];
$i = 0;
foreach ($c as &$v) {
    echo "c:$v\n";
    $c = array_splice($c, 0);
    if (++$i == 2) {
        break;
    }
}
unset($v);

$d = [1, 2, 3, 4];
$i = 0;
foreach ($d as &$v) {
    echo "d:$v\n";
    if ($i++ == 0) {
        $d = array_splice($d, 1);
    }
}
unset($v);

$e = [1, 2, 3, 4, 5, 0];
foreach ($e as &$v) {
    echo "e:$v\n";
    if ($v == 3) {
        rsort($e);
    }
}
"#,
        b"a:1\na:3\nb:0=1\nb:1=2\nb:2=3\nc:1\nc:1\nd:1\nd:2\nd:3\nd:4\ne:1\ne:2\ne:3\ne:2\ne:1\ne:0\n",
        0,
    );
}

#[test]
fn fused_bitand_dimension() {
    super::assert_php(
        r#"<?php
class BitAndArrayAccess implements ArrayAccess {
    public function offsetExists($offset): bool { return $offset === 2; }
    public function offsetGet($offset): mixed { return $offset + 40; }
    public function offsetSet($offset, $value): void {}
    public function offsetUnset($offset): void {}
}

$values = [10, 20, 30, 40];
$index = 2;
$hit = $values[$index & 3];

$missing = [7];
$missing_index = 3;
set_error_handler(function ($code, $message) {
    echo $code, ':', $message, "\n";
});
$miss = $missing[$missing_index & 3];
restore_error_handler();

$alias =& $values;
$alias_hit = $alias[$index & 3];
$ref_index =& $index;
$ref_hit = $values[$ref_index & 3];
$object_hit = (new BitAndArrayAccess)[$index & 3];

var_export([$hit, $miss, $alias_hit, $ref_hit, $object_hit]);
"#,
        b"2:Undefined array key 3\narray (\n  0 => 30,\n  1 => NULL,\n  2 => 30,\n  3 => 30,\n  4 => 42,\n)",
        0,
    );
}

#[test]
fn fused_bitand_dimension_add() {
    super::assert_php(
        r#"<?php
class BitAndAddArrayAccess implements ArrayAccess {
    public function offsetExists($offset): bool { return $offset === 2; }
    public function offsetGet($offset): mixed { return $offset + 40; }
    public function offsetSet($offset, $value): void {}
    public function offsetUnset($offset): void {}
}

$values = [10, 20, 30, 40];
$index = 2;
$sum = 0;
for ($i = 0; $i < 3; $i++) {
    $sum = $sum + $values[$index & 3];
}

$missing = [7];
$missing_index = 3;
set_error_handler(function ($code, $message) {
    echo $code, ':', $message, "\n";
});
$missing_sum = 0;
$missing_sum = $missing_sum + $missing[$missing_index & 3];
restore_error_handler();

$alias =& $values;
$alias_sum = 0;
$alias_sum = $alias_sum + $alias[$index & 3];
$object_sum = 0;
$object_sum = $object_sum + (new BitAndAddArrayAccess)[$index & 3];

var_export([$sum, $missing_sum, $alias_sum, $object_sum]);
"#,
        b"2:Undefined array key 3\narray (\n  0 => 90,\n  1 => 0,\n  2 => 30,\n  3 => 42,\n)",
        0,
    );
}

#[test]
fn fused_foreach_add() {
    super::assert_php(
        r#"<?php
$values = [1, 2, 3, 4];
$sum = 0;
foreach ($values as $value) {
    $sum = $sum + $value;
}

$mixed = [1, '2', 3];
$mixed_sum = 0;
foreach ($mixed as $value) {
    $mixed_sum = $mixed_sum + $value;
}

$bound = 0;
$bound_ref =& $bound;
foreach ($values as $value) {
    $bound_ref = $bound_ref + $value;
}

var_export([$sum, $value, $mixed_sum, $bound]);
"#,
        b"array (\n  0 => 10,\n  1 => 4,\n  2 => 6,\n  3 => 10,\n)",
        0,
    );
}

#[test]
fn hash_snapshot_reinsert() {
    super::assert_php(
        super::shared::ARRAYS_HASH_SNAPSHOT_REINSERT,
        r#"array(3) {
  ["first"]=>
  int(1)
  ["shared"]=>
  int(8)
  ["last"]=>
  int(4)
}
int(8)
string(6) "shared"
int(8)
array(7) {
  ["shared"]=>
  &int(8)
  ["last"]=>
  int(4)
  ["first"]=>
  int(10)
  ["sku.92"]=>
  int(92)
  ["sku.93"]=>
  int(93)
  ["sku.94"]=>
  int(94)
  ["sku.95"]=>
  int(95)
}
array(7) {
  [0]=>
  string(7) "new.293"
  [1]=>
  string(7) "new.294"
  [2]=>
  string(7) "new.295"
  [3]=>
  string(7) "new.296"
  [4]=>
  string(7) "new.297"
  [5]=>
  string(7) "new.298"
  [6]=>
  string(7) "new.299"
}
int(696)
int(8)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn in_place() {
    super::assert_php(
        super::shared::ARRAYS_IN_PLACE,
        r#"4|1,2,3,4
4|1,2,3
1|2,3
3|0,2,3
1,2,3|3,2,1
0:a 0:b 0:c |
0:a 0:b 0:c |
0:a 2:b 4:c |x,x,x,a,b,c
0:a 2:b 4:c |x,x,x,a,b,c
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn integer_dimension_modes() {
    super::assert_php(
        super::shared::ARRAYS_INTEGER_DIMENSION_MODES,
        r#"array(5) {
  [0]=>
  int(0)
  [1]=>
  NULL
  [2]=>
  string(7) "missing"
  [3]=>
  bool(false)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(1)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(true)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(2)
  [1]=>
  int(0)
  [2]=>
  int(0)
  [3]=>
  bool(true)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(3)
  [1]=>
  string(1) "0"
  [2]=>
  string(1) "0"
  [3]=>
  bool(true)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(4)
  [1]=>
  float(1.5)
  [2]=>
  float(1.5)
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
array(5) {
  [0]=>
  int(5)
  [1]=>
  string(4) "live"
  [2]=>
  string(4) "live"
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
Undefined array key 6
array(5) {
  [0]=>
  int(6)
  [1]=>
  NULL
  [2]=>
  string(7) "missing"
  [3]=>
  bool(false)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(7)
  [1]=>
  NULL
  [2]=>
  string(7) "missing"
  [3]=>
  bool(false)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(7)
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  bool(true)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(7)
  [1]=>
  int(45)
  [2]=>
  int(45)
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
Undefined array key -1
array(5) {
  [0]=>
  int(-1)
  [1]=>
  NULL
  [2]=>
  string(7) "missing"
  [3]=>
  bool(false)
  [4]=>
  bool(true)
}
Undefined array key 9223372036854775807
array(5) {
  [0]=>
  int(9223372036854775807)
  [1]=>
  NULL
  [2]=>
  string(7) "missing"
  [3]=>
  bool(false)
  [4]=>
  bool(true)
}
array(5) {
  [0]=>
  int(-1)
  [1]=>
  string(8) "negative"
  [2]=>
  string(8) "negative"
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
bool(true)
array(5) {
  [0]=>
  int(-9223372036854775808)
  [1]=>
  string(3) "low"
  [2]=>
  string(3) "low"
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
bool(true)
array(5) {
  [0]=>
  int(9223372036854775807)
  [1]=>
  string(4) "high"
  [2]=>
  string(4) "high"
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
bool(true)
array(5) {
  [0]=>
  int(7)
  [1]=>
  int(45)
  [2]=>
  int(45)
  [3]=>
  bool(true)
  [4]=>
  bool(false)
}
bool(true)
Undefined array key 8
Undefined array key 8
array(5) {
  [0]=>
  int(8)
  [1]=>
  NULL
  [2]=>
  string(7) "missing"
  [3]=>
  bool(false)
  [4]=>
  bool(true)
}
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn list_assign_scalar() {
    super::assert_php(
        r#"<?php
// `list($a, $b) = $scalar` warns "Cannot use <type> as array" once per element
// (PHP's is_list branch of fetch_dimension_address_read); a string
// container warns too, unlike `$s[0]`.
foreach ([20, 1.5, "str", true, false, null] as $v) {
    list($a, $b) = $v;
    var_dump($a, $b);
}
$s = "xy";
var_dump($s[1]);
list($c) = $s;
var_dump($c);
list($d) = [1, 2];
var_dump($d);
[$e, [$f, $g]] = [1, [2, 3]];
var_dump($e, $f, $g);"#,
        r#"
Warning: Cannot use int as array in /case.php on line 6

Warning: Cannot use int as array in /case.php on line 6
NULL
NULL

Warning: Cannot use float as array in /case.php on line 6

Warning: Cannot use float as array in /case.php on line 6
NULL
NULL

Warning: Cannot use string as array in /case.php on line 6

Warning: Cannot use string as array in /case.php on line 6
NULL
NULL

Warning: Cannot use bool as array in /case.php on line 6

Warning: Cannot use bool as array in /case.php on line 6
NULL
NULL

Warning: Cannot use bool as array in /case.php on line 6

Warning: Cannot use bool as array in /case.php on line 6
NULL
NULL
NULL
NULL
string(1) "y"

Warning: Cannot use string as array in /case.php on line 11
NULL
int(1)
int(1)
int(2)
int(3)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn list_local_lifetimes() {
    super::assert_php(
        super::shared::ARRAYS_LIST_LOCAL_LIFETIMES,
        r#"drop previous
drop unused
int(5)
string(6) "nested"
int(6)
int(6)
int(2)
int(2)
int(3)
int(4)
int(9)
drop nested
int(1)
int(0)
bool(false)
int(11)
int(12)
int(13)
int(14)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn literal_construction() {
    super::assert_php(
        super::shared::ARRAYS_LITERAL_CONSTRUCTION,
        r#"array(8) {
  [0]=>
  int(0)
  [1]=>
  int(4)
  [2]=>
  int(5)
  [3]=>
  string(2) "04"
  [4]=>
  string(2) "-0"
  [5]=>
  int(-9223372036854775808)
  [6]=>
  string(19) "9223372036854775808"
  [7]=>
  int(6)
}
int(1)
int(4)
int(3)
int(5)
int(1)
int(4)
int(1)
array(8) {
  [0]=>
  int(0)
  [1]=>
  int(4)
  [2]=>
  int(5)
  [3]=>
  string(2) "04"
  [4]=>
  string(2) "-0"
  [5]=>
  int(-9223372036854775808)
  [6]=>
  string(19) "9223372036854775808"
  [7]=>
  int(6)
}
int(5)
int(8)
int(7)
int(9)
int(5)
int(8)
int(5)
int(1)
int(2)
int(3)
int(7)
array(3) {
  [0]=>
  &int(9)
  [1]=>
  &int(10)
  ["name"]=>
  int(2)
}
Undefined array key 1
int(9)
NULL
read 1
drop first
read 2
array(2) {
  ["key"]=>
  int(1)
  [0]=>
  int(2)
}
drop object
array(2) {
  ["key"]=>
  int(3)
  [0]=>
  int(4)
}
drop occupied
Cannot add element to the array as the next element is already occupied
done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn merge_empty_and_keys() {
    super::assert_php(
        r#"<?php
function check(array $a) {
    foreach ([array_merge([], $a), array_merge($a, [])] as $merged) {
        var_dump($merged, current($merged), key($merged));
        $merged[] = 'appended';
        var_dump(array_keys($merged), $a);
    }
}
check([]);
$a = ['a', 'b', 'c'];
next($a);
check($a);
unset($a[2]);
check($a);
unset($a[0]);
check($a);
check([3 => 'three', 0 => 'zero']);
$a = ['x' => 1, 8 => 'delete', 'y' => 2];
unset($a[8]);
next($a);
check($a);
check(['x' => 1, 0 => 2]);
$x = 10;
$a = ['x' => &$x];
$b = array_merge([], $a);
$b['x'] = 11;
var_dump($x, $a, $b);
unset($x, $b);
$b = array_merge($a, []);
var_dump(ReflectionReference::fromArrayElement($a, 'x') !== null,
    ReflectionReference::fromArrayElement($b, 'x') !== null);
$b['x'] = 12;
var_dump($a, $b);
$a = [1, 2, 3, 2];
unset($a[1]);
var_dump(array_keys($a), array_keys($a, 2), array_keys($a, '2', true));
var_dump(array_merge([4 => 'a', 'x' => 1], ['x' => 2, 9 => 'b']));
var_dump(count(array_keys(range(1, 4096))), count(array_merge(range(1, 2048), range(1, 2048))));

$a = ['x' => 1, 'y' => 2];
next($a);
foreach ([array_merge([], $a), array_merge($a, [])] as $b) {
    var_dump(current($b), key($b));
    $b['x'] = 9;
    var_dump($a, $b);
}
$x = 1;
$a = ['x' => &$x];
$c = $a;
$b = array_merge([], $a);
$b['x'] = 2;
var_dump($x, $a, $b, $c);
"#,
        r#"array(0) {
}
bool(false)
NULL
array(1) {
  [0]=>
  int(0)
}
array(0) {
}
array(0) {
}
bool(false)
NULL
array(1) {
  [0]=>
  int(0)
}
array(0) {
}
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
string(1) "b"
int(1)
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
  [3]=>
  int(3)
}
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
string(1) "b"
int(1)
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
  [3]=>
  int(3)
}
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
}
string(1) "b"
int(1)
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(3)
}
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
}
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
}
string(1) "b"
int(1)
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(3)
}
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
}
array(1) {
  [0]=>
  string(1) "b"
}
string(1) "b"
int(0)
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(1)
}
array(1) {
  [1]=>
  string(1) "b"
}
array(1) {
  [0]=>
  string(1) "b"
}
string(1) "b"
int(0)
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(1)
}
array(1) {
  [1]=>
  string(1) "b"
}
array(2) {
  [0]=>
  string(5) "three"
  [1]=>
  string(4) "zero"
}
string(5) "three"
int(0)
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
}
array(2) {
  [3]=>
  string(5) "three"
  [0]=>
  string(4) "zero"
}
array(2) {
  [0]=>
  string(5) "three"
  [1]=>
  string(4) "zero"
}
string(5) "three"
int(0)
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
}
array(2) {
  [3]=>
  string(5) "three"
  [0]=>
  string(4) "zero"
}
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(2)
}
int(2)
string(1) "y"
array(3) {
  [0]=>
  string(1) "x"
  [1]=>
  string(1) "y"
  [2]=>
  int(9)
}
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(2)
}
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(2)
}
int(2)
string(1) "y"
array(3) {
  [0]=>
  string(1) "x"
  [1]=>
  string(1) "y"
  [2]=>
  int(9)
}
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(2)
}
array(2) {
  ["x"]=>
  int(1)
  [0]=>
  int(2)
}
int(1)
string(1) "x"
array(3) {
  [0]=>
  string(1) "x"
  [1]=>
  int(0)
  [2]=>
  int(1)
}
array(2) {
  ["x"]=>
  int(1)
  [0]=>
  int(2)
}
array(2) {
  ["x"]=>
  int(1)
  [0]=>
  int(2)
}
int(1)
string(1) "x"
array(3) {
  [0]=>
  string(1) "x"
  [1]=>
  int(0)
  [2]=>
  int(1)
}
array(2) {
  ["x"]=>
  int(1)
  [0]=>
  int(2)
}
int(11)
array(1) {
  ["x"]=>
  &int(11)
}
array(1) {
  ["x"]=>
  &int(11)
}
bool(false)
bool(false)
array(1) {
  ["x"]=>
  int(11)
}
array(1) {
  ["x"]=>
  int(12)
}
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
array(1) {
  [0]=>
  int(3)
}
array(0) {
}
array(3) {
  [0]=>
  string(1) "a"
  ["x"]=>
  int(2)
  [1]=>
  string(1) "b"
}
int(4096)
int(4096)
int(2)
string(1) "y"
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(2)
}
array(2) {
  ["x"]=>
  int(9)
  ["y"]=>
  int(2)
}
int(2)
string(1) "y"
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(2)
}
array(2) {
  ["x"]=>
  int(9)
  ["y"]=>
  int(2)
}
int(2)
array(1) {
  ["x"]=>
  &int(2)
}
array(1) {
  ["x"]=>
  &int(2)
}
array(1) {
  ["x"]=>
  &int(2)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn merge_recursive_and_map_refs() {
    super::assert_php(
        super::shared::ARRAYS_MERGE_RECURSIVE_AND_MAP_REFS,
        r#"array(2) {
  [0]=>
  int(42)
  [1]=>
  int(24)
}
array(3) {
  ["k1"]=>
  &string(2) "v1"
  ["k2"]=>
  string(2) "v2"
  [0]=>
  &string(2) "v1"
}
array(2) {
  [0]=>
  &string(2) "v1"
  [1]=>
  &string(2) "v1"
}
array(1) {
  ["a"]=>
  &string(2) "v1"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn mixed_integer_updates() {
    super::assert_php(
        super::shared::ARRAYS_MIXED_INTEGER_UPDATES,
        r#"int(30)
int(31)
int(32)
int(33)
int(34)
int(35)
int(36)
int(37)
int(38)
array(8) {
  ["before"]=>
  bool(true)
  [-1]=>
  int(32)
  [0]=>
  int(33)
  ["00"]=>
  int(34)
  [9223372036854775807]=>
  int(35)
  [-9223372036854775808]=>
  int(36)
  [-3]=>
  &int(37)
  [20]=>
  int(38)
}
int(37)
array(8) {
  ["before"]=>
  bool(true)
  [0]=>
  int(9)
  ["00"]=>
  int(34)
  [9223372036854775807]=>
  int(35)
  [-9223372036854775808]=>
  int(36)
  [-3]=>
  &int(37)
  [20]=>
  int(38)
  [-1]=>
  int(22)
}
array(8) {
  ["before"]=>
  bool(true)
  [-1]=>
  int(32)
  [0]=>
  int(33)
  ["00"]=>
  int(34)
  [9223372036854775807]=>
  int(35)
  [-9223372036854775808]=>
  int(36)
  [-3]=>
  &int(37)
  [20]=>
  int(38)
}
array(5) {
  [0]=>
  int(40)
  [1]=>
  int(20)
  [2]=>
  int(30)
  [-2]=>
  int(34)
  [3]=>
  int(5)
}
Cannot assign null to reference held by property TypedCell::$n of type int
array(2) {
  ["mixed"]=>
  bool(true)
  [-1]=>
  &int(8)
}
int(8)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn multisort() {
    super::assert_php(
        super::shared::ARRAYS_MULTISORT,
        r#"array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
array(3) {
  [0]=>
  int(20)
  [1]=>
  int(10)
  [2]=>
  int(30)
}
array(3) {
  [0]=>
  string(1) "c"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "a"
}
array(3) {
  [0]=>
  int(30)
  [1]=>
  int(10)
  [2]=>
  int(20)
}
array(3) {
  [0]=>
  string(1) "1"
  [1]=>
  string(2) "10"
  [2]=>
  string(1) "2"
}
array(3) {
  [0]=>
  string(1) "1"
  [1]=>
  string(1) "2"
  [2]=>
  string(2) "10"
}
array(3) {
  [0]=>
  string(1) "1"
  [1]=>
  int(2)
  [2]=>
  string(2) "10"
}
array(3) {
  ["y"]=>
  int(1)
  ["z"]=>
  int(2)
  ["x"]=>
  int(3)
}
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(1)
}
array(3) {
  [0]=>
  string(1) "z"
  [1]=>
  string(1) "x"
  [2]=>
  string(1) "y"
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    string(1) "a"
  }
  [1]=>
  array(2) {
    [0]=>
    int(2)
    [1]=>
    string(1) "b"
  }
}
TypeError: array_multisort(): Argument #1 ($array) must be an array or a sort flag
ArgumentCountError: array_multisort() expects at least 1 argument, 0 given
ValueError: Array sizes are inconsistent
int(1)
int(-1)
int(-1)
int(-1)
int(-1)
int(-1)
array(2) {
  [0]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
  [1]=>
  array(1) {
    [0]=>
    int(3)
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_append_guards() {
    super::assert_php(
        super::shared::ARRAYS_NESTED_APPEND_GUARDS,
        r#"[[[{"n":0},{"n":1},{"n":2}]],[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4}],[[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}],[[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}]]]]]]
[{"-1":[{"n":0},{"n":1},{"n":2}]},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4}],{"-1":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}],{"-1":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}]]}]}]
[{"2":[{"n":0},{"n":1},{"n":2}]},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4}],{"2":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}],{"2":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}]]}]}]
[{"02":[{"n":0},{"n":1},{"n":2}]},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4}],{"02":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}],{"02":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}]]}]}]
[{"tier":[{"n":0},{"n":1},{"n":2}]},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4}],{"tier":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}],{"tier":[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33},[{"n":0},{"n":1},{"n":2},{"n":3},{"n":4},{"n":5},{"n":6},{"n":7},{"n":8},{"n":9},{"n":10},{"n":11},{"n":12},{"n":13},{"n":14},{"n":15},{"n":16},{"n":17},{"n":18},{"n":19},{"n":20},{"n":21},{"n":22},{"n":23},{"n":24},{"n":25},{"n":26},{"n":27},{"n":28},{"n":29},{"n":30},{"n":31},{"n":32},{"temporary":33}]]}]}]
[[1,2,3,[[1,2,3]],[1,2,3,[[1,2,3]]]],[1,2,3,[[1,2,3]],[1,2,3,[[1,2,3]]],"a","b",42],[[1,2,3,[[1,2,3]],[1,2,3,[[1,2,3]]],"a","b",42]]]
[["a","b"],[["a","b","c"]]]
Cannot add element to the array as the next element is already occupied
string(6) "result"
array(1) {
  [0]=>
  array(4) {
    [0]=>
    int(1)
    [2]=>
    int(3)
    [3]=>
    string(6) "result"
    [4]=>
    NULL
  }
}
Undefined variable $undefined
[["replacement"]]
release
drop 0
drop 1
drop 2
drop 3
drop 4
drop 5
drop 6
drop 7
drop 8
drop 9
"#.as_bytes(),
        0,
    );
}

#[test]
fn nested_reference_append() {
    super::assert_php(
        super::shared::ARRAYS_NESTED_REFERENCE_APPEND,
        r#"[[0,"s0",1,"s1",2,"s2",3,"s3",4,"s4"],150,150,"s74"]
147=s73
148=74
149=s74
150=added
150=added
152

Cannot add element to the array as the next element is already occupied
[] operator not supported for strings
[[0,"s0",1,"s1",2,"s2",3,"s3",4,"s4"],150,150,"s74"]
147=s73
148=74
149=s74
150=added
150=added
152

Cannot add element to the array as the next element is already occupied
[] operator not supported for strings
[[0,"s0",1,"s1",2,"s2",3,"s3",4,"s4"],150,150,"s74"]
147=s73
148=74
149=s74
150=added
150=added
152

Cannot add element to the array as the next element is already occupied
[] operator not supported for strings
[[0,"s0",1,"s1",2,"s2",3,"s3",4,"s4"],150,150,"s74"]
147=s73
148=74
149=s74
150=added
150=added
152

Cannot add element to the array as the next element is already occupied
[] operator not supported for strings
Cannot assign string to reference held by property TypedList::$items of type array
70 69
Undefined variable $undefined
["new"]
0 128
0 256
0 384
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn offset_diagnostics() {
    super::assert_php(
        r#"<?php
// Per-fetch-mode array offset diagnostics: null and float offsets, invalid
// offset types, and the wording each fetch mode uses.

$c = ['' => 5, 5 => 'x', 'a' => 1];
$n = null;
$f = 5.5;

echo "-- null offset --\n";
var_dump($c[$n]);
$c[$n] = 1;
$c[$n] += 1;
var_dump(isset($c[$n]));
var_dump(empty($c[$n]));
var_dump($c[$n] ?? 'dflt');
$r = &$c[$n];
unset($c[$n]);

echo "-- float offset --\n";
var_dump($c[$f]);
$c[$f] = 2;
$c[$f] += 1;
var_dump(isset($c[$f]));
var_dump($c[$f] ?? 'dflt');
$r = &$c[$f];
unset($c[$f]);

echo "-- unset of a nested null offset --\n";
$a = ['' => ['' => 1]];
unset($a[$n][$n]);
var_dump($a);

echo "-- invalid offset types --\n";
$bad = [];
$obj = new stdClass;
foreach (['read', 'isset', 'coalesce'] as $how) {
    try {
        match ($how) {
            'read' => $c[$bad],
            'isset' => isset($c[$bad]),
            'coalesce' => $c[$bad] ?? 1,
        };
    } catch (Error $e) {
        echo $how, ': ', $e->getMessage(), "\n";
    }
}
try {
    unset($c[$bad]);
} catch (Error $e) {
    echo 'unset: ', $e->getMessage(), "\n";
}
try {
    isset($obj[$n]);
} catch (Error $e) {
    echo 'object: ', $e->getMessage(), "\n";
}

echo "-- unset through an ArrayAccess result --\n";
class Coll implements ArrayAccess {
    public function offsetExists(mixed $o): bool { return true; }
    public function offsetGet(mixed $o): mixed { return 1; }
    public function offsetSet(mixed $o, mixed $v): void { echo "set\n"; }
    public function offsetUnset(mixed $o): void { echo "unset $o\n"; }
}
$coll = new Coll;
try {
    unset($coll[$n][$n]);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

echo "-- ArrayObject IS fetch converts the key once --\n";
$ao = new ArrayObject(['' => ['x' => 1]]);
var_dump(isset($ao[$n]));
var_dump(isset($ao[$n][$n]));
"#,
        r#"-- null offset --

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 10
int(5)

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 11

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 12

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 13
bool(true)

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 14
bool(false)

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 15
int(2)

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 16
-- float offset --

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 20
string(1) "x"

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 21

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 22

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 23
bool(true)

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 24
int(3)

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 25

Deprecated: Implicit conversion from float 5.5 to int loses precision in /case.php on line 26
-- unset of a nested null offset --

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 30
array(1) {
  [""]=>
  array(0) {
  }
}
-- invalid offset types --
read: Cannot access offset of type array on array
isset: Cannot access offset of type array in isset or empty
coalesce: Cannot access offset of type array on array
unset: Cannot unset offset of type array on array
object: Cannot use object of type stdClass as array
-- unset through an ArrayAccess result --

Notice: Indirect modification of overloaded element of Coll has no effect in /case.php on line 67
Cannot unset offset in a non-array variable
-- ArrayObject IS fetch converts the key once --

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 74
bool(true)

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 75

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 75
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn offset_float_handler_destroys() {
    super::assert_php(
        r#"<?php
// A float array offset can warn, and that warning's error handler can destroy
// the array under the lookup (find_array_dim_slow's GC_TRY_ADDREF guard).
set_error_handler(function ($no, $str) {
    global $ary;
    $ary = null;
    echo "err: $str\n";
});

$ary = [0 => "zero"];
var_dump(isset($ary[1.0E+42]));
var_dump($ary);

$ary = [0 => "zero"];
var_dump(array_key_exists(1.0E+42, $ary));

$ary = [0 => "zero"];
var_dump($ary[1.0E+42] ?? "default");

// an immutable (literal) table cannot be destroyed: the lookup just misses
var_dump(isset([1][1.0E+42]));
"#,
        r#"err: The float 1.0E+42 is not representable as an int, cast occurred
bool(true)
NULL
err: The float 1.0E+42 is not representable as an int, cast occurred
bool(true)
err: The float 1.0E+42 is not representable as an int, cast occurred
string(4) "zero"
err: The float 1.0E+42 is not representable as an int, cast occurred
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_bucket_lifecycle() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_BUCKET_LIFECYCLE,
        r#"0:[["front","replacement","tail"],{"named\u0000key":"mixed","reference":"changed"},{"named\u0000key":"mixed","reference":"changed"},[]]
[]
1:[["front","replacement","tail"],{"named\u0000key":"mixed","reference":"changed"},{"named\u0000key":"mixed","reference":"changed"},[0]]
[0]
7:[{"0":"front","1":"replacement","2":"tail","named\u0000key":"mixed","reference":"changed"},[1,3,5],{"1":1,"3":3,"5":5,"named\u0000key":"mixed","reference":"changed"},[0,1,2,3,4,5,6]]
[0,1,2,3,4,5,6]
8:[{"0":"front","1":"replacement","2":"tail","3":7,"named\u0000key":"mixed","reference":"changed"},[1,3,5],{"1":1,"3":3,"5":5,"7":7,"named\u0000key":"mixed","reference":"changed"},[0,1,2,3,4,5,6,7]]
[0,1,2,3,4,5,6,7]
17:[{"0":"front","1":"replacement","2":"tail","3":7,"4":9,"5":11,"6":13,"7":15,"named\u0000key":"mixed","reference":"changed"},[1,3,5],{"1":1,"3":3,"5":5,"7":7,"9":9,"11":11,"13":13,"15":15,"named\u0000key":"mixed","reference":"changed"},[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]]
[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]
129:[{"0":"front","1":"replacement","2":"tail","3":7,"4":9,"5":11,"6":13,"7":15,"8":17,"9":19,"10":21,"11":23,"12":25,"13":27,"14":29,"15":31,"16":33,"17":35,"18":37,"19":39,"20":41,"21":43,"22":45,"23":47,"24":49,"25":51,"26":53,"27":55,"28":57,"29":59,"30":61,"31":63,"32":65,"33":67,"34":69,"35":71,"36":73,"37":75,"38":77,"39":79,"40":81,"41":83,"42":85,"43":87,"44":89,"45":91,"46":93,"47":95,"48":97,"49":99,"50":101,"51":103,"52":105,"53":107,"54":109,"55":111,"56":113,"57":115,"58":117,"59":119,"60":121,"61":123,"62":125,"63":127,"named\u0000key":"mixed","reference":"changed"},[1,3,5],{"1":1,"3":3,"5":5,"7":7,"9":9,"11":11,"13":13,"15":15,"17":17,"19":19,"21":21,"23":23,"25":25,"27":27,"29":29,"31":31,"33":33,"35":35,"37":37,"39":39,"41":41,"43":43,"45":45,"47":47,"49":49,"51":51,"53":53,"55":55,"57":57,"59":59,"61":61,"63":63,"65":65,"67":67,"69":69,"71":71,"73":73,"75":75,"77":77,"79":79,"81":81,"83":83,"85":85,"87":87,"89":89,"91":91,"93":93,"95":95,"97":97,"99":99,"101":101,"103":103,"105":105,"107":107,"109":109,"111":111,"113":113,"115":115,"117":117,"119":119,"121":121,"123":123,"125":125,"127":127,"named\u0000key":"mixed","reference":"changed"},[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128]]
[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127,128]
[[0,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,100,101],{"0":0,"48":48,"49":49,"50":50,"51":51,"52":52,"53":53,"54":54,"55":55,"56":56,"57":57,"58":58,"59":59,"60":60,"61":61,"62":62,"63":63,"switch":100,"64":101}]
deep released
"#.as_bytes(),
        0,
    );
}

#[test]
fn owned_callback_snapshots() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_CALLBACK_SNAPSHOTS,
        r#"compact warning
{"present":"first","tail":"last"}:0
2
8:{"nested":4}
8:first:tail:last:tail
pointer warnings:5
["remove"]:["left",8,"replacement","right"]
["left",9,"replacement","right"]
[1,"a","b",2]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_cursor_lifecycle() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_CURSOR_LIFECYCLE,
        r#"0:0:0:2:3
0=1001; size=2
0:1:0:2:3
0=1001; size=2
1:0:1:2:3
0=1001; size=2
1:1:1:2:3
0=1001; size=2
3:0:1:3:4
0=1001;2=2; size=4
3:1:1:3:4
0=1001;2=2; size=4
17:0:1:12:13
0=1001;2=2;4=3;5=12;6=11;7=9; size=13
17:1:1:12:13
0=1001;2=2;4=3;5=12;6=11;7=9; size=13
129:0:1:87:88
0=1001;2=2;4=3;5=125;6=123;7=122; size=88
129:1:1:87:88
0=1001;2=2;4=3;5=125;6=123;7=122; size=88
cleanup:cleanup,2,3
start,end
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_header_lifecycle() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_HEADER_LIFECYCLE,
        r#"array(2) {
  ["nested"]=>
  array(1) {
    [0]=>
    array(1) {
      ["x"]=>
      int(1)
    }
  }
  ["ref"]=>
  &int(8)
}
array(2) {
  ["nested"]=>
  array(1) {
    [0]=>
    array(1) {
      ["x"]=>
      int(9)
    }
  }
  ["ref"]=>
  &int(8)
}
bool(true)
bool(false)
self gc:1
array(2) {
  ["nested"]=>
  array(1) {
    [0]=>
    array(1) {
      ["x"]=>
      int(1)
    }
  }
  ["ref"]=>
  &int(11)
}
array(2) {
  ["nested"]=>
  array(1) {
    [0]=>
    array(1) {
      ["x"]=>
      int(12)
    }
  }
  ["ref"]=>
  &int(11)
}
int(11)
array(2) {
  ["nested"]=>
  array(1) {
    [0]=>
    array(1) {
      ["x"]=>
      int(1)
    }
  }
  ["ref"]=>
  &int(11)
}
array(3) {
  ["nested"]=>
  array(1) {
    [0]=>
    array(1) {
      ["x"]=>
      int(1)
    }
  }
  ["ref"]=>
  &int(11)
  ["extra"]=>
  int(13)
}
drop:first
drop:nested
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(5) "first"
    [1]=>
    array(1) {
      ["retained"]=>
      string(5) "first"
    }
  }
  [1]=>
  array(2) {
    [0]=>
    string(6) "nested"
    [1]=>
    array(1) {
      ["retained"]=>
      string(6) "nested"
    }
  }
}
deep released
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_index_lifecycle() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_INDEX_LIFECYCLE,
        r#"0:1:21:42:-148
shift:42:22
splice:3:20:{"grow19":-19,"1":"number","2":"last"}
1:2:22:42:-168
shift:42:23
splice:3:21:{"grow20":-20,"1":"number","2":"last"}
17:18:46:42:-560
shift:1:47
splice:3:45:{"grow36":-36,"1":"number","2":"last"}
129:130:214:42:-6888
shift:1:215
splice:3:213:{"grow148":-148,"1":"number","2":"last"}
2048:2049:3093:42:-1088660
shift:1:3094
splice:3:3092:{"grow2067":-2067,"1":"number","2":"last"}
first:1
second:2
third:3
fourth:4
fifth:5
nested released
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_nested_snapshots() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_NESTED_SNAPSHOTS,
        r#"[[8,10],["tail",20],[null,30]]
[[1,10,1],[2,20,1],[3,30,1],[null,40,1]]:0:0:4
{"a":3,"c":2}:10
set comparison stopped:2
a,b,b:first,second,third
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_snapshots() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_SNAPSHOTS,
        r#"0:2:[42,{"value":0}]:same
1:3:[42,{"value":1}]:same
5:5:[42,{"value":5}]:same
17:13:[42,{"value":17}]:same
129:88:[42,{"value":129}]:same
{"object":{"value":7},"props":{"plain":3,"hook":5}}
serialize,get
{"http":{"method":"GET","header":"X-Test: snapshot"},"ssl":{"verify_peer":false}}
[11,2]:11
SensitiveParameterValue:2
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_sort_snapshots() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_SORT_SNAPSHOTS,
        r#"{"first":1,"duplicate":1,"second":2,"third":3}:{"third":3,"first":1,"second":2,"duplicate":1}:6
sort comparison stopped:3:[4,3,7,2,6,5,1]
{"b":4,"a":12,"c":12}
0:0:0
1:1:1
3:3:6
17:16:137
129:128:8257
"#.as_bytes(),
        0,
    );
}

#[test]
fn owned_splice_scratch() {
    super::assert_php(
        super::shared::ARRAYS_OWNED_SPLICE_SCRATCH,
        r#"0:0:0:0=2001;1=3001;size=2:[2001,3001]
0:0:1:r0;0=2001;r0;1=3001;size=2:[2001,3001]
0:1:0:last=1001;0=3001;size=2:{"last":1001,"0":3001}
0:1:1:last=1001;r0;0=3001;size=2:{"last":1001,"0":3001}
1:0:0:0=0;1=3001;size=2:[0,3001]
1:0:1:0=0;r0;1=3001;size=2:[0,3001]
1:1:0:0=0;1=3001;size=2:[0,3001]
1:1:1:0=0;r1;1=3001;size=2:[0,3001]
3:0:0:0=0;1=3001;size=2:[0,3001]
3:0:1:0=0;r1;1=3001;size=2:[0,3001]
3:1:0:0=0;1=3001;size=2:[0,3001]
3:1:1:0=0;r2;1=3001;size=2:[0,3001]
17:0:0:0=0;1=3001;2=5;3=6;4=8;5=9;size=10:[0,3001,5]
17:0:1:0=0;r2;1=3001;2=5;3=6;4=8;5=9;size=10:[0,3001,5]
17:1:0:0=0;1=3001;2=5;3=6;4=8;5=9;size=11:[0,3001,5]
17:1:1:0=0;r2;1=3001;2=5;3=6;4=8;5=9;size=11:[0,3001,5]
129:0:0:0=0;1=3001;2=5;3=6;4=8;5=9;size=84:[0,3001,5]
129:0:1:0=0;r2;1=3001;2=5;3=6;4=8;5=9;size=84:[0,3001,5]
129:1:0:0=0;1=3001;2=5;3=6;4=8;5=9;size=85:[0,3001,5]
129:1:1:0=0;r2;1=3001;2=5;3=6;4=8;5=9;size=85:[0,3001,5]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn packed_capacity() {
    super::assert_php(
        r#"<?php
function dynamicCapacity($v) {
    return [8 => $v, 10, 20, 30, 40, 50, 60, 70, 80];
}
function capacityByReference(&$v) {
    return [8 => &$v, 10, 20, 30, 40, 50, 60, 70, 80];
}
$v = 9;
debug_zval_dump([1 => '*'], [7 => 1], [8 => 1], [1 => 1, 3 => 2, 12 => 3]);
debug_zval_dump([0, 1, 2, 3, 8 => 4], [0, 1, 2, 3, 4, 15 => 5], [0, 1, 2, 3, 4, 16 => 5]);
debug_zval_dump([8 => 9, 10, 20, 30, 40, 50, 60, 70, 80], dynamicCapacity($v));
$refs = capacityByReference($v);
$v = 11;
var_dump($refs[8], array_keys($refs));
$tail = ['x', 'y'];
$unpacked = [1 => 'a', 7 => 'b', ...$tail];
debug_zval_dump($unpacked);
$a = [1 => 'first', 7 => 'last'];
next($a);
$a[] = 'append';
var_dump(key($a), current($a), $a);
$it = new ArrayIterator([1 => 11, 7 => 77]);
$it->next();
$it->append(88);
var_dump($it->key(), $it->current());
$it->next();
var_dump($it->key(), $it->current());
"#,
        r#"array(1) packed refcount(2){
  [1]=>
  string(1) "*" interned
}
array(1) packed refcount(2){
  [7]=>
  int(1)
}
array(1) refcount(2){
  [8]=>
  int(1)
}
array(3) refcount(2){
  [1]=>
  int(1)
  [3]=>
  int(2)
  [12]=>
  int(3)
}
array(5) refcount(2){
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
  [3]=>
  int(3)
  [8]=>
  int(4)
}
array(6) packed refcount(2){
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
  [3]=>
  int(3)
  [4]=>
  int(4)
  [15]=>
  int(5)
}
array(6) refcount(2){
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
  [3]=>
  int(3)
  [4]=>
  int(4)
  [16]=>
  int(5)
}
array(9) refcount(2){
  [8]=>
  int(9)
  [9]=>
  int(10)
  [10]=>
  int(20)
  [11]=>
  int(30)
  [12]=>
  int(40)
  [13]=>
  int(50)
  [14]=>
  int(60)
  [15]=>
  int(70)
  [16]=>
  int(80)
}
array(9) refcount(1){
  [8]=>
  int(9)
  [9]=>
  int(10)
  [10]=>
  int(20)
  [11]=>
  int(30)
  [12]=>
  int(40)
  [13]=>
  int(50)
  [14]=>
  int(60)
  [15]=>
  int(70)
  [16]=>
  int(80)
}
int(11)
array(9) {
  [0]=>
  int(8)
  [1]=>
  int(9)
  [2]=>
  int(10)
  [3]=>
  int(11)
  [4]=>
  int(12)
  [5]=>
  int(13)
  [6]=>
  int(14)
  [7]=>
  int(15)
  [8]=>
  int(16)
}
array(4) packed refcount(2){
  [1]=>
  string(1) "a" interned
  [7]=>
  string(1) "b" interned
  [8]=>
  string(1) "x" interned
  [9]=>
  string(1) "y" interned
}
int(7)
string(4) "last"
array(3) {
  [1]=>
  string(5) "first"
  [7]=>
  string(4) "last"
  [8]=>
  string(6) "append"
}
int(7)
int(77)
int(8)
int(88)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn packed_location_writes() {
    super::assert_php(
        r#"<?php
class PackedWriteTarget {
    public array $items = [1, 2];
}

$array = [1, 2];
$alias =& $array;
$copy = $alias;
$key = 1;
$alias[$key] = 3;
$alias[$key] = 4;
var_dump($copy, $array);

$object = new PackedWriteTarget();
$copy = $object->items;
$object->items[0] = 5;
$object->items[0] = 6;
$element =& $object->items[1];
$object->items[1] = 7;
var_dump($copy, $object->items, $element);

unset($object->items[0]);
$object->items[0] = 8;
$object->items[-1] = 9;
var_dump($object->items, $object->items[1] = 10, $element);
"#,
        r#"array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(4)
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(6)
  [1]=>
  &int(7)
}
int(7)
array(3) {
  [1]=>
  &int(10)
  [0]=>
  int(8)
  [-1]=>
  int(9)
}
int(10)
int(10)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn path_segment_unset() {
    super::assert_php(
        super::shared::ARRAYS_PATH_SEGMENT_UNSET,
        r#"[[],["next"]]
[[],["next"]]
0= [[""],{"1":"next"}]
0= [[""],{"1":"next"}]
0= [[""],{"1":"next"}]
0= [[""],{"1":"next"}]
0= [[""],{"1":"next"}]
[[],["next"]]
0= [[""],{"1":"next"}]
0=2e [["."],{"1":"next"}]
0=2e [["."],{"1":"next"}]
0= 1= [["",""],{"2":"next"}]
0= 1= [["",""],{"2":"next"}]
0= 1= [["",""],{"2":"next"}]
[[],["next"]]
[[],["next"]]
0=6669656c64 [["field"],{"1":"next"}]
0=6669656c64 [["field"],{"1":"next"}]
0=6669656c64 [["field"],{"1":"next"}]
0=6669656c64 [["field"],{"1":"next"}]
0=6669656c64 [["field"],{"1":"next"}]
0=61 [["a"],{"1":"next"}]
0=61 1=62 [["a","b"],{"2":"next"}]
0=612e622e [["a.b."],{"1":"next"}]
0=612e622e [["a.b."],{"1":"next"}]
0=61 1=622e [["a","b."],{"2":"next"}]
0=61 1=62 2= [["a","b",""],{"3":"next"}]
0=61 1=62 2= [["a","b",""],{"3":"next"}]
0= 1=61 [["","a"],{"2":"next"}]
0= 1=61 2= [["","a",""],{"3":"next"}]
0=2e612e2e62 [[".a..b"],{"1":"next"}]
0=2e612e2e62 [[".a..b"],{"1":"next"}]
0= 1=612e2e62 [["","a..b"],{"2":"next"}]
0= 1=61 2= 3=62 [["","a","","b"],{"4":"next"}]
0= 1=61 2= 3=62 [["","a","","b"],{"4":"next"}]
[[],["next"]]
0=7800 [["x\u0000"],{"1":"next"}]
0=78002e0079 [["x\u0000.\u0000y"],{"1":"next"}]
0=78002e0079 [["x\u0000.\u0000y"],{"1":"next"}]
0=7800 1=0079 [["x\u0000","\u0000y"],{"2":"next"}]
0=7800 1=0079 [["x\u0000","\u0000y"],{"2":"next"}]
0=7800 1=0079 [["x\u0000","\u0000y"],{"2":"next"}]
string(5) "alias"
int(19)
string(4) "tail"
int(3)
array(2) {
  ["first"]=>
  int(1)
  ["tail"]=>
  int(3)
}
removed before,after
array(3) {
  ["before"]=>
  int(1)
  ["after"]=>
  int(2)
  ["inserted"]=>
  int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn print_r_doubles() {
    super::assert_php(
        r#"<?php
print_r(1.5);
echo "|";
print_r(INF);
echo "|";
print_r(-INF);
echo "|";
print_r(NAN);
echo "|";
print_r(0.1 + 0.2);
echo "\n";
print_r([1.5, INF, -INF, NAN]);
"#,
        b"1.5|INF|-INF|NAN|0.3\nArray\n(\n    [0] => 1.5\n    [1] => INF\n    [2] => -INF\n    [3] => NAN\n)\n",
        0,
    );
}

#[test]
fn print_r_nested() {
    super::assert_php(
        r#"<?php print_r([1, [2, [3, "x" => 4]], 5]); print_r([]);"#,
        r#"Array
(
    [0] => 1
    [1] => Array
        (
            [0] => 2
            [1] => Array
                (
                    [0] => 3
                    [x] => 4
                )

        )

    [2] => 5
)
Array
(
)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pure_assign_dim() {
    super::assert_php(
        r#"<?php
$a = [0];
for ($i = 0; $i < 4; $i++) {
    $a[0] = $i;
}
var_dump($a);

$shared = [0];
$copy = $shared;
for ($i = 0; $i < 2; $i++) {
    $shared[0] = $i + 3;
}
var_dump($shared, $copy);

$value = 7;
$referenced = [0];
$referenced[0] =& $value;
for ($i = 0; $i < 2; $i++) {
    $referenced[0] = $i;
}
var_dump($referenced, $value);

$container = [0];
$alias =& $container;
for ($i = 0; $i < 2; $i++) {
    $alias[0] = $i + 9;
}
var_dump($container, $alias);

$other = [0];
for ($i = 0; $i < 2; $i++) {
    $other[1] = $i;
    $other['0'] = $i + 5;
}
var_dump($other);
"#,
        r#"array(1) {
  [0]=>
  int(3)
}
array(1) {
  [0]=>
  int(4)
}
array(1) {
  [0]=>
  int(0)
}
array(1) {
  [0]=>
  &int(1)
}
int(1)
array(1) {
  [0]=>
  int(10)
}
array(1) {
  [0]=>
  int(10)
}
array(2) {
  [0]=>
  int(6)
  [1]=>
  int(1)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn range_input_types() {
    super::assert_php(
        r#"<?php
// range() classifies each boundary like php_range_process_input (array.c:2933)
var_dump(range('a', 'h', 2.0));
var_dump(range('A', 'D'));
var_dump(range('d', 'A', 2));
var_dump(range('5', '5'));
var_dump(range('1', '10', 3));
var_dump(range(4.5, 4.2, 0.1));
try { range('', 3); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
try { range('ab', 3); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range('a', 3); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range('a', 'z', 100); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(1, 3, -1); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(1, 7, 0); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(1.0, 7.0, fdiv(0, 0)); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(0, 100_000_000_000, 0.1); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
try { range(PHP_INT_MIN, PHP_INT_MAX, 1); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
var_dump(count(range(PHP_INT_MIN + 513, PHP_INT_MIN)));
"#,
        r#"array(4) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "c"
  [2]=>
  string(1) "e"
  [3]=>
  string(1) "g"
}
array(4) {
  [0]=>
  string(1) "A"
  [1]=>
  string(1) "B"
  [2]=>
  string(1) "C"
  [3]=>
  string(1) "D"
}
array(18) {
  [0]=>
  string(1) "d"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "`"
  [3]=>
  string(1) "^"
  [4]=>
  string(1) "\"
  [5]=>
  string(1) "Z"
  [6]=>
  string(1) "X"
  [7]=>
  string(1) "V"
  [8]=>
  string(1) "T"
  [9]=>
  string(1) "R"
  [10]=>
  string(1) "P"
  [11]=>
  string(1) "N"
  [12]=>
  string(1) "L"
  [13]=>
  string(1) "J"
  [14]=>
  string(1) "H"
  [15]=>
  string(1) "F"
  [16]=>
  string(1) "D"
  [17]=>
  string(1) "B"
}
array(1) {
  [0]=>
  string(1) "5"
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(4)
  [2]=>
  int(7)
  [3]=>
  int(10)
}
array(4) {
  [0]=>
  float(4.5)
  [1]=>
  float(4.4)
  [2]=>
  float(4.3)
  [3]=>
  float(4.2)
}

Warning: range(): Argument #1 ($start) must not be empty, casted to 0 in /case.php on line 9

Warning: range(): Argument #1 ($start) must be a single byte, subsequent bytes are ignored in /case.php on line 10

Warning: range(): Argument #2 ($end) must be a single byte string if argument #1 ($start) is a single byte string, argument #1 ($start) converted to 0 in /case.php on line 10

Warning: range(): Argument #2 ($end) must be a single byte string if argument #1 ($start) is a single byte string, argument #1 ($start) converted to 0 in /case.php on line 11
range(): Argument #3 ($step) must be less than the range spanned by argument #1 ($start) and argument #2 ($end)
range(): Argument #3 ($step) must be greater than 0 for increasing ranges
range(): Argument #3 ($step) cannot be 0
range(): Argument #3 ($step) must be a finite number, NAN provided
The supplied range exceeds the maximum array size by 998926258177.0 elements: start=0.0, end=100000000000.0, step=0.1. Max size: 1073741824
The supplied range exceeds the maximum array size by 18446744072635809792 elements: start=-9223372036854775808, end=9223372036854775807, step=1. Calculated size: 18446744073709551615. Maximum size: 1073741824.
int(514)
"#.as_bytes(),
        0,
    );
}

#[test]
fn read_view_callback_observation() {
    super::assert_php(
        r#"<?php
$a = ['x' => 'old'];
$writer = new Fiber(function () use (&$a) {
    $a['x'] .= new class {
        public function __toString(): string {
            Fiber::suspend('writer-ready');
            return '-rhs';
        }
    };
});
var_dump($writer->start());
$reader = new Fiber(function () use (&$a) {
    $out = array_filter($a, function ($value) {
        Fiber::suspend('reader-ready');
        var_dump($value);
        return true;
    });
    var_dump($out);
});
var_dump($reader->start());
$writer->resume();
var_dump($a);
$reader->resume();
"#,
        r#"string(12) "writer-ready"
string(12) "reader-ready"
array(1) {
  ["x"]=>
  string(7) "old-rhs"
}
string(3) "old"
array(1) {
  ["x"]=>
  string(7) "old-rhs"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn scalar_overwrite() {
    super::assert_php(
        super::shared::ARRAYS_SCALAR_OVERWRITE,
        r#"array(3) {
  [0]=>
  int(10)
  [1]=>
  int(20)
  [2]=>
  int(30)
}
array(7) {
  [0]=>
  float(2.5)
  [1]=>
  float(2.5)
  [2]=>
  float(2.5)
  [-1]=>
  float(2.5)
  ["01"]=>
  float(2.5)
  ["x"]=>
  float(2.5)
  ["y"]=>
  float(2.5)
}
int(1)
int(7)
0=7
2=2.5
-1=2.5
01=2.5
x=2.5
y=2.5
1=5
3=9
array(8) {
  [0]=>
  &int(11)
  [2]=>
  int(11)
  [-1]=>
  int(11)
  ["01"]=>
  int(11)
  ["x"]=>
  int(11)
  ["y"]=>
  int(11)
  [1]=>
  int(6)
  [3]=>
  int(11)
}
int(8)
array(3) {
  [0]=>
  int(5)
  [1]=>
  int(4)
  [2]=>
  int(4)
}
drop 9
array(3) {
  [0]=>
  int(5)
  [1]=>
  int(12)
  [2]=>
  int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn shared_singleton_unset() {
    super::assert_php(
        super::shared::ARRAYS_SHARED_SINGLETON_UNSET,
        r#"int(0)
NULL
NULL
bool(false)
int(2)
string(4) "next"
array(1) {
  [0]=>
  NULL
}
array(1) {
  [2]=>
  string(4) "next"
}
int(0)
bool(false)
NULL
bool(false)
int(2)
string(4) "next"
array(1) {
  [0]=>
  bool(false)
}
array(1) {
  [2]=>
  string(4) "next"
}
int(0)
int(42)
NULL
bool(false)
int(2)
string(4) "next"
array(1) {
  [0]=>
  int(42)
}
array(1) {
  [2]=>
  string(4) "next"
}
int(0)
float(0.5)
NULL
bool(false)
int(2)
string(4) "next"
array(1) {
  [0]=>
  float(0.5)
}
array(1) {
  [2]=>
  string(4) "next"
}
int(0)
string(3) "xxx"
NULL
bool(false)
int(2)
string(4) "next"
array(1) {
  [0]=>
  string(3) "xxx"
}
array(1) {
  [2]=>
  string(4) "next"
}
int(0)
string(6) "amount"
NULL
bool(false)
int(1)
string(4) "next"
array(1) {
  [0]=>
  string(6) "amount"
}
array(1) {
  [1]=>
  string(4) "next"
}
int(5)
string(5) "other"
NULL
bool(false)
int(6)
string(4) "next"
array(1) {
  [5]=>
  string(5) "other"
}
array(1) {
  [6]=>
  string(4) "next"
}
string(1) "s"
string(4) "hash"
NULL
bool(false)
int(0)
string(4) "next"
array(1) {
  ["s"]=>
  string(4) "hash"
}
array(1) {
  [0]=>
  string(4) "next"
}
int(0)
string(7) "initial"
NULL
bool(false)
int(1)
string(4) "next"
array(1) {
  [0]=>
  &string(7) "initial"
}
array(1) {
  [1]=>
  string(4) "next"
}
array(1) {
  [0]=>
  &string(7) "changed"
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [1]=>
  int(9)
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [1]=>
  int(9)
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [1]=>
  int(9)
}
array(1) {
  [0]=>
  int(7)
}
array(2) {
  [0]=>
  int(7)
  [1]=>
  int(9)
}
array(1) {
  [0]=>
  int(7)
}
array(2) {
  [0]=>
  int(7)
  [1]=>
  int(9)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn shift_key_owner() {
    super::assert_php(
        r#"<?php
$key = str_repeat('k', 17);
$array = [$key => 1, 'tail' => 2];
var_dump(array_shift($array));
debug_zval_dump($key);
var_dump($array);
"#,
        b"int(1)\nstring(17) \"kkkkkkkkkkkkkkkkk\" refcount(2)\narray(1) {\n  [\"tail\"]=>\n  int(2)\n}\n",
        0,
    );
}

#[test]
fn shift_mixed_cursor() {
    super::assert_php(
        r#"<?php
$a = ['a' => 1, 'b' => 2, 'c' => 3];
foreach ($a as $key => &$value) {
    echo "$key:$value ";
    if ($key === 'b') array_shift($a);
}
echo "\n";
"#,
        b"a:1 b:2 c:3 \n",
        0,
    );
}

#[test]
fn sort_callback_mutation() {
    super::assert_php(
        r#"<?php
// Comparisons can run userland (__toString / comparator) that mutates the
// array. asort sorts in place, so the mutation survives (GH-16648); the user
// sorts sort a duplicate and install it regardless (php_usort).
class C {
    public function __toString(): string {
        global $arr;
        for ($i = 0; $i < 10; $i++) {
            $arr[$i] = $i;
        }
        return '3';
    }
}
$arr = ['a' => '1', '3' => new C, '2' => '2'];
asort($arr);
var_dump($arr);

$u = ['c', 'a', 'b'];
usort($u, function ($x, $y) use (&$u) {
    $u[] = 'z';
    return $x <=> $y;
});
var_export($u);
echo "\n";

$v = ['c', 'a', 'b'];
uasort($v, function ($x, $y) use (&$v) {
    $v['k'] = 'z';
    return $x <=> $y;
});
var_export($v);
echo "\n";
"#,
        r#"array(11) {
  ["a"]=>
  string(1) "1"
  [3]=>
  int(3)
  [2]=>
  int(2)
  [0]=>
  int(0)
  [1]=>
  int(1)
  [4]=>
  int(4)
  [5]=>
  int(5)
  [6]=>
  int(6)
  [7]=>
  int(7)
  [8]=>
  int(8)
  [9]=>
  int(9)
}
array (
  0 => 'a',
  1 => 'b',
  2 => 'c',
)
array (
  1 => 'a',
  2 => 'b',
  0 => 'c',
)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn sort_self_ref() {
    super::assert_php(
        r#"<?php
// arsort while an element references the sorted array: the table's hash
// index is empty during the sort (HT_HASH_RESET), see bug63882_2
$a = [];
$a['x'] = [1];
$a['y'] = 2;
$a['z'] = 's';
$a[0] =& $a;
arsort($a);
var_export(array_keys($a));
echo "\n";
$b = [5, 6];
$b[0] =& $b;
arsort($b);
echo "ok\n";
"#,
        b"array (\n  0 => 0,\n  1 => 'x',\n  2 => 'z',\n  3 => 'y',\n)\nok\n",
        0,
    );
}

#[test]
fn sort_trivial_pointer() {
    super::assert_php(
        r#"<?php
foreach (['sort', 'rsort', 'asort', 'arsort', 'natsort', 'natcasesort', 'ksort', 'krsort', 'usort', 'uasort', 'uksort'] as $function) {
    for ($kind = 0; $kind < 3; $kind++) {
        $array = $kind === 0 ? [] : [1];
        if ($kind === 1) unset($array[0]);
        next($array);
        if (in_array($function, ['usort', 'uasort', 'uksort'], true)) {
            $function($array, static fn($left, $right) => $left <=> $right);
        } else {
            $function($array);
        }
        echo $function, ':', $kind, ':';
        var_dump(key($array));
    }
}
"#,
        r#"sort:0:NULL
sort:1:NULL
sort:2:int(0)
rsort:0:NULL
rsort:1:NULL
rsort:2:int(0)
asort:0:NULL
asort:1:NULL
asort:2:NULL
arsort:0:NULL
arsort:1:NULL
arsort:2:NULL
natsort:0:NULL
natsort:1:NULL
natsort:2:NULL
natcasesort:0:NULL
natcasesort:1:NULL
natcasesort:2:NULL
ksort:0:NULL
ksort:1:NULL
ksort:2:NULL
krsort:0:NULL
krsort:1:NULL
krsort:2:NULL
usort:0:NULL
usort:1:NULL
usort:2:int(0)
uasort:0:NULL
uasort:1:NULL
uasort:2:int(0)
uksort:0:NULL
uksort:1:NULL
uksort:2:int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn sparse_literal_cache() {
    super::assert_php(
        super::shared::ARRAYS_SPARSE_LITERAL_CACHE,
        b"int(3)\nbool(false)\narray(3) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(2)\n  [2]=>\n  int(5)\n}\nint(0)\nint(11)\nint(14)\nint(2)\nint(17)\nint(5)\nint(11)\nint(0)\n0=11 2=14 5=17 \narray(6) {\n  [0]=>\n  int(11)\n  [2]=>\n  int(14)\n  [5]=>\n  int(17)\n  [6]=>\n  string(4) \"next\"\n  [1]=>\n  string(4) \"edit\"\n  [3]=>\n  string(4) \"back\"\n}\narray(3) {\n  [0]=>\n  int(11)\n  [2]=>\n  int(14)\n  [5]=>\n  int(17)\n}\narray(3) {\n  [0]=>\n  int(11)\n  [1]=>\n  int(14)\n  [2]=>\n  int(17)\n}\narray(4) {\n  [0]=>\n  int(11)\n  [2]=>\n  int(14)\n  [5]=>\n  int(17)\n  [1]=>\n  string(1) \"*\"\n}\nint(4)\nbool(false)\narray(4) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(3)\n  [2]=>\n  int(6)\n  [3]=>\n  int(7)\n}\nint(1)\nstring(1) \"a\"\nstring(1) \"b\"\nint(3)\nstring(1) \"d\"\nint(7)\nstring(1) \"a\"\nint(1)\n1=a 3=b 6=c 7=d \narray(5) {\n  [1]=>\n  string(4) \"edit\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n  [8]=>\n  string(4) \"next\"\n  [3]=>\n  string(4) \"back\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\narray(4) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  string(1) \"c\"\n  [3]=>\n  string(1) \"d\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\narray(2) {\n  [2]=>\n  array(2) {\n    [1]=>\n    string(1) \"a\"\n    [2]=>\n    int(0)\n  }\n  [4]=>\n  array(2) {\n    [0]=>\n    string(1) \"b\"\n    [2]=>\n    string(1) \"c\"\n  }\n}\narray(2) {\n  [2]=>\n  array(1) {\n    [1]=>\n    string(1) \"a\"\n  }\n  [4]=>\n  array(2) {\n    [0]=>\n    string(1) \"b\"\n    [2]=>\n    string(1) \"c\"\n  }\n}\narray(2) {\n  [0]=>\n  string(4) \"file\"\n  [1]=>\n  string(1) \"*\"\n}\narray(4) {\n  [1]=>\n  string(2) \"a!\"\n  [3]=>\n  string(2) \"b!\"\n  [6]=>\n  string(2) \"c!\"\n  [7]=>\n  string(2) \"d!\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\nint(3)\nbool(false)\narray(3) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(2)\n  [2]=>\n  int(5)\n}\nint(0)\nint(11)\nint(14)\nint(2)\nint(17)\nint(5)\nint(11)\nint(0)\n0=11 2=14 5=17 \narray(6) {\n  [0]=>\n  int(11)\n  [2]=>\n  int(14)\n  [5]=>\n  int(17)\n  [6]=>\n  string(4) \"next\"\n  [1]=>\n  string(4) \"edit\"\n  [3]=>\n  string(4) \"back\"\n}\narray(3) {\n  [0]=>\n  int(11)\n  [2]=>\n  int(14)\n  [5]=>\n  int(17)\n}\narray(3) {\n  [0]=>\n  int(11)\n  [1]=>\n  int(14)\n  [2]=>\n  int(17)\n}\narray(4) {\n  [0]=>\n  int(11)\n  [2]=>\n  int(14)\n  [5]=>\n  int(17)\n  [1]=>\n  string(1) \"*\"\n}\nint(4)\nbool(false)\narray(4) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(3)\n  [2]=>\n  int(6)\n  [3]=>\n  int(7)\n}\nint(1)\nstring(1) \"a\"\nstring(1) \"b\"\nint(3)\nstring(1) \"d\"\nint(7)\nstring(1) \"a\"\nint(1)\n1=a 3=b 6=c 7=d \narray(5) {\n  [1]=>\n  string(4) \"edit\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n  [8]=>\n  string(4) \"next\"\n  [3]=>\n  string(4) \"back\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\narray(4) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  string(1) \"c\"\n  [3]=>\n  string(1) \"d\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\narray(2) {\n  [2]=>\n  array(2) {\n    [1]=>\n    string(1) \"a\"\n    [2]=>\n    int(1)\n  }\n  [4]=>\n  array(2) {\n    [0]=>\n    string(1) \"b\"\n    [2]=>\n    string(1) \"c\"\n  }\n}\narray(2) {\n  [2]=>\n  array(1) {\n    [1]=>\n    string(1) \"a\"\n  }\n  [4]=>\n  array(2) {\n    [0]=>\n    string(1) \"b\"\n    [2]=>\n    string(1) \"c\"\n  }\n}\narray(2) {\n  [0]=>\n  string(4) \"file\"\n  [1]=>\n  string(1) \"*\"\n}\narray(4) {\n  [1]=>\n  string(2) \"a!\"\n  [3]=>\n  string(2) \"b!\"\n  [6]=>\n  string(2) \"c!\"\n  [7]=>\n  string(2) \"d!\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\narray(4) {\n  [1]=>\n  string(1) \"a\"\n  [3]=>\n  string(1) \"b\"\n  [6]=>\n  string(1) \"c\"\n  [7]=>\n  string(1) \"d\"\n}\n",
        0,
    );
}

#[test]
fn splice_dtor_modifies() {
    super::assert_php(
        r#"<?php
// php_splice holds its own reference while it works: a destructor that runs on
// a removed element and writes to the caller's array copies it, orphaning the
// table being spliced (array.c:3550, GH-16649). One that leaves the variable
// alone is fine.
class Appends { public function __destruct() { global $a; $a[] = 'from dtor'; } }
$a = ['x', new Appends, 'y'];
try {
    array_splice($a, 1, 1);
    echo "no error\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

class Quiet { public function __destruct() { echo "quiet dtor\n"; } }
$b = ['x', new Quiet, 'y'];
$r = array_splice($b, 1, 1);
var_dump($b, count($r));

// a destructor that only reads the array keeps the splice intact
class Reads { public function __destruct() { global $c; echo "count ", count($c), "\n"; } }
$c = ['x', new Reads, 'y'];
try {
    array_splice($c, 1, 1);
    echo "kept\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($c);
"#,
        r#"Array was modified during array_splice operation
array(2) {
  [0]=>
  string(1) "x"
  [1]=>
  string(1) "y"
}
int(1)
count 2
kept
array(2) {
  [0]=>
  string(1) "x"
  [1]=>
  string(1) "y"
}
quiet dtor
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn string_key_hash() {
    super::assert_php(
        super::shared::ARRAYS_STRING_KEY_HASH,
        r#"int(1)
bool(true)
bool(true)
int(2)
bool(true)
bool(true)
int(1)
bool(true)
bool(true)
int(2)
bool(true)
bool(true)
NULL
bool(false)
bool(true)
int(1)
bool(true)
bool(true)
NULL
bool(false)
bool(false)
int(126)
bool(true)
bool(true)
NULL
bool(false)
bool(false)
NULL
bool(false)
bool(true)
NULL
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn temporary_key_operands() {
    super::assert_php(
        super::shared::ARRAYS_TEMPORARY_KEY_OPERANDS,
        r#"key
string(1) "1"
bool(true)
bool(true)
key
string(2) "01"
bool(true)
bool(true)
key
string(0) ""
bool(true)
bool(true)
key
string(7) "missing"
bool(false)
bool(false)
key
string(1) "1"
bool(true)
bool(true)
key
string(0) ""
bool(true)
bool(false)
key
string(2) "-1"
bool(false)
bool(false)
bool(true)
string(1) "x"
key
released
bool(true)
after lookup
key
released
Cannot access offset of type array on array
key
8192 Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
bool(true)
bool(true)
key
bool(true)
key
8192 Implicit conversion from float 1.25 to int loses precision
bool(true)
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn temporary_write_guards() {
    super::assert_php(
        super::shared::ARRAYS_TEMPORARY_WRITE_GUARDS,
        r#"array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(8)
  [1]=>
  int(2)
}
int(17)
string(2) "27"
drop first
drop second
done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn unset_string_offsets() {
    super::assert_php(
        r#"<?php
$a = [1, 2, 3];
unset($a[1]);
echo count($a), ":", $a[0], $a[2], "\n";
unset($a);
echo isset($a) ? "set" : "unset", "\n";
$s = "hello";
echo $s[0], $s[4], "\n";
$s[0] = "H";
echo $s, "\n";
"#,
        b"2:13\nunset\nho\nHello\n",
        0,
    );
}

#[test]
fn user_sort_callback_sees_original() {
    super::assert_php(
        r#"<?php
// php_usort sorts a duplicate (array_dup), so a comparison callback
// still reaches the original array while it runs; sort()/ksort() mutate in
// place and reset the hash first, so their callbacks see no keys.
class Sorter {
    private $a = ['foo-test' => [1], '-' => [2], 'bar-test' => [3]];
    private function cmp($x, $y) {
        var_dump(isset($this->a[$x]), isset($this->a[$y]));
        return $x <=> $y;
    }
    function run() {
        uksort($this->a, [$this, 'cmp']);
        return array_keys($this->a);
    }
}
var_dump((new Sorter)->run());
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
array(3) {
  [0]=>
  string(1) "-"
  [1]=>
  string(8) "bar-test"
  [2]=>
  string(8) "foo-test"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn var_export_int_slots() {
    super::assert_php(
        r#"<?php
// var_export quotes an object property name but prints an integer slot bare
// (ext/standard/var.c:507 php_object_element_export)
$x = new SplFixedArray(2);
$x[0] = 1;
$x[1] = 'a';
var_export($x);
echo "\n";

class P {
    public $n = 1;
}
$p = new P;
$p->{'0'} = 'zero';
var_export($p);
echo "\n";
"#,
        r#"\SplFixedArray::__set_state(array(
   0 => 1,
   1 => 'a',
))

Deprecated: Creation of dynamic property P::$0 is deprecated in /case.php on line 14
\P::__set_state(array(
   'n' => 1,
   '0' => 'zero',
))
"#
        .as_bytes(),
        0,
    );
}
