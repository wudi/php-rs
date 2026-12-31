#[test]
fn array_self_ref() {
    super::assert_php(
        r#"<?php
// PHP's fast_equal_check short-circuits on identical HashTable pointers, so a
// self-referencing array equals itself without recursing.
$arr = [1];
$arr[1] = &$arr;
var_dump($arr[1] === $arr);
var_dump($arr[1] == $arr);
var_dump($arr === $arr);
var_dump($arr == $arr);

// a copy is a different HashTable: no short-circuit, guarded recursion
$copy = $arr;
var_dump($copy === $arr);
var_dump($copy[1] === $arr);

// nested but distinct
$a = [1];
$b = [1];
$b[1] = &$b;
$a[1] = &$a;
var_dump($a === $b);
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)

Fatal error: Uncaught Error: Nesting level too deep - recursive dependency? in /case.php:21
Stack trace:
#0 {main}
  thrown in /case.php on line 21
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn constants() {
    super::assert_php(
        r#"<?php
define("APP_NAME", "php-rs");
define("LIMIT", 42);
echo APP_NAME, "|", constant("LIMIT"), "|", defined("APP_NAME") ? "y" : "n", "|", defined("NOPE") ? "y" : "n", "\n";
echo time() > 1700000000 ? "t" : "f", "\n";
echo gettype(microtime(true)), "\n";
"#,
        b"php-rs|42|y|n\nt\ndouble\n",
        0,
    );
}

#[test]
fn debug_zval_dump_debug_info() {
    super::assert_php(
        r#"<?php
// A handler's temporary debug array owns its entries, so debug_zval_dump
// counts that reference; a standard property table does not.
class Magic {
    public $p = 1;
    public function __debugInfo() {
        return ['x' => new stdClass, 'list' => [new stdClass]];
    }
}
class Plain {
    public $p = 1;
    public $o;
    public function __construct() {
        $this->o = new stdClass;
    }
}
debug_zval_dump(new Magic);
debug_zval_dump(new Plain);
"#,
        r#"object(Magic)#1 (2) refcount(1){
  ["x"]=>
  object(stdClass)#2 (0) refcount(1){
  }
  ["list"]=>
  array(1) packed refcount(1){
    [0]=>
    object(stdClass)#3 (0) refcount(1){
    }
  }
}
object(Plain)#1 (2) refcount(1){
  ["p"]=>
  int(1)
  ["o"]=>
  object(stdClass)#3 (0) refcount(1){
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn get_defined_vars() {
    super::assert_php(
        r#"<?php
function snapshot(): void {
    $fixed = 7;
    $name = 'dynamic';
    $$name = 9;

    $vars = get_defined_vars();
    echo $vars['fixed'], '|', $vars['dynamic'], '|',
        array_key_exists('vars', $vars) ? 'yes' : 'no', "\n";

    $vars['fixed'] = 10;
    echo $fixed, "\n";
}

snapshot();
"#,
        b"7|9|no\n7\n",
        0,
    );
}

#[test]
fn json_decode() {
    super::assert_php(
        r#"<?php
$a = json_decode('{"x": 1, "y": [true, null, "s"]}', true);
echo $a["x"], "|", $a["y"][0] === true ? "t" : "f", "|", $a["y"][2], "\n";
$o = json_decode('{"name": "Ann", "age": 30}');
echo $o->name, "|", $o->age, "\n";
print_r(json_decode('[1, 2.5, "three"]', true));
var_dump(json_decode('3.14', true), json_decode('42', true), json_decode('true', true), json_decode('null', true));
echo json_decode('{"a":"\\u00e9\\ud83d\\ude00"}', true)["a"], "\n";
var_dump(json_decode('{bad'));
"#,
        r#"1|t|s
Ann|30
Array
(
    [0] => 1
    [1] => 2.5
    [2] => three
)
float(3.14)
int(42)
bool(true)
NULL
é😀
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_call_symbol_table() {
    super::assert_php(
        r#"<?php
$shared = 'global';
function nestedSymbols($argument) {
    var_dump(array_keys(get_defined_vars()));
    $local = 'shared';
    $$local = 'local';
    var_dump($$local);
    unset($shared);
    var_dump(isset($$local));
}
call_user_func('nestedSymbols', 1);
var_dump($shared);
"#,
        b"array(1) {\n  [0]=>\n  string(8) \"argument\"\n}\nstring(5) \"local\"\nbool(false)\nstring(6) \"global\"\n",
        0,
    );
}

#[test]
fn ref_assign_dim() {
    super::assert_php(
        r#"<?php
// ASSIGN_DIM separates the array before it dereferences OP_DATA, so a
// reference to the same array is appended as the array itself.
$a = [];
$tmp = &$a;
$a[] = $tmp;
var_dump($a[0] === $a);
var_dump(count($a));

$b = [];
$b[] = &$b;
var_dump($b[0] === $b);

// a plain (non-reference) copy stays a snapshot
$c = [1];
$c[] = $c;
var_dump($c[1] === $c);
var_dump($c[1]);
"#,
        b"bool(true)\nint(1)\nbool(true)\nbool(false)\narray(1) {\n  [0]=>\n  int(1)\n}\n",
        0,
    );
}

#[test]
fn types() {
    super::assert_php(
        r#"<?php
$i = 1; $f = 1.5; $s = "x"; $b = true; $n = null; $a = [1]; $cl = function() {};
echo gettype($i), "|", gettype($f), "|", gettype($s), "|", gettype($b), "|", gettype($n), "|", gettype($a), "|", gettype($cl), "\n";
echo is_int($i) ? "y" : "n", is_string($s) ? "y" : "n", is_numeric("42") ? "y" : "n", is_numeric("4x") ? "y" : "n", "\n";
echo array_key_exists("a", ["a" => 1]) ? "y" : "n", array_key_exists("b", ["a" => 1]) ? "y" : "n", "\n";
echo array_search(2, ["x" => 1, "y" => 2]), "|", (array_search(9, [1]) === false ? "f" : "t"), "\n";
$k = 5;
print_r(compact("k", "missing"));
"#,
        r#"integer|double|string|boolean|NULL|array|object
yyyn
yn
y|f

Warning: compact(): Undefined variable $missing in /case.php on line 8
Array
(
    [k] => 5
)
"#
        .as_bytes(),
        0,
    );
}
