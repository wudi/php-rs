#[test]
fn call_user_func() {
    super::assert_php(
        r#"<?php
// call_user_func / call_user_func_array: all callable forms
function twice($x) { return $x * 2; }
echo call_user_func('twice', 21), "\n";
echo call_user_func(function($a){ return $a + 1; }, 41), "\n";
class M { static function s($v) { return "s$v"; } function m($v) { return "m$v"; } }
echo call_user_func(['M', 's'], 1), "\n";
$o = new M();
echo call_user_func([$o, 'm'], 2), "\n";
echo call_user_func_array('twice', [10]), "\n";
echo call_user_func_array([$o, 'm'], [3]), "\n";
echo call_user_func('M::s', 4), "\n";
// string builtin arg coercion (weak typing)
var_dump(strlen(123), strtoupper(456), strrev(789), ucfirst(123));
var_dump(str_repeat("ab", 3), str_repeat("a", 2.9));
// exceptions inside call_user_func propagate
function boom() { throw new Exception("b"); }
try { call_user_func('boom'); } catch (Exception $e) { echo "caught ", $e->getMessage(), "\n"; }
"#,
        r#"42
42
s1
m2
20
m3
s4
int(3)
string(3) "456"
string(3) "987"
string(3) "123"

Deprecated: Implicit conversion from float 2.9 to int loses precision in /case.php on line 15
string(6) "ababab"
string(2) "aa"
caught b
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn callable_type_hint_deprecation() {
    super::assert_php(
        r#"<?php
// A callable-typed parameter resolves the value while checking it, which emits
// the self/parent/static deprecation (check_type_slow).
class A {
    public function foo() {}
}
class B extends A {
    public function test() {
        $this->take("self::foo");
        $this->take(["parent", "foo"]);
        $this->take(["B", "static::foo"]);
    }
    public function take(callable $c) {}
}
(new B())->test();
"#,
        r#"
Deprecated: Use of "self" in callables is deprecated in /case.php on line 13

Deprecated: Use of "parent" in callables is deprecated in /case.php on line 13

Deprecated: Callables of the form ["B", "static::foo"] are deprecated in /case.php on line 13
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fcc() {
    super::assert_php(
        r#"<?php
// first-class callable syntax f(...)
function add($a, $b) { return $a + $b; }
$f = add(...);
echo $f(2, 3), "\n";
class C { static function s($x) { return "s$x"; } function m($x) { return "m$x"; } }
echo C::s(...)(7), "\n";
$o = new C();
echo $o->m(...)(8), "\n";
echo strlen(...)("hello"), "\n";
// passing FCC around
$g = array_map(add(...), [1, 2, 3], [10, 20, 30]);
var_dump($g);
"#,
        b"5\ns7\nm8\n5\narray(3) {\n  [0]=>\n  int(11)\n  [1]=>\n  int(22)\n  [2]=>\n  int(33)\n}\n",
        0,
    );
}

#[test]
fn invalid_callbacks() {
    super::assert_php(
        r#"<?php
// fcall_info_init diagnostics for non-callable arguments
class foo
{
    private function bar()
    {
    }
    protected function baz()
    {
    }
}
$f = new foo;

$cases = [
    'unknown class' => 'UndefC::test',
    'private method' => [$f, 'bar'],
    'protected method' => [$f, 'baz'],
    'missing method' => [$f, 'nope'],
    'unknown function' => 'undef_fn',
    'empty array' => [],
    'non-class first member' => [1, 'x'],
    'missing static method' => ['stdClass', 'nope'],
];
foreach ($cases as $label => $cb) {
    echo "$label: ";
    try {
        call_user_func($cb);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    call_user_func_array('undef_fn', []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    array_map('undef_fn', [1]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"unknown class: call_user_func(): Argument #1 ($callback) must be a valid callback, class "UndefC" not found
private method: call_user_func(): Argument #1 ($callback) must be a valid callback, cannot access private method foo::bar()
protected method: call_user_func(): Argument #1 ($callback) must be a valid callback, cannot access protected method foo::baz()
missing method: call_user_func(): Argument #1 ($callback) must be a valid callback, class foo does not have a method "nope"
unknown function: call_user_func(): Argument #1 ($callback) must be a valid callback, function "undef_fn" not found or invalid function name
empty array: call_user_func(): Argument #1 ($callback) must be a valid callback, array callback must have exactly two members
non-class first member: call_user_func(): Argument #1 ($callback) must be a valid callback, first array member is not a valid class name or object
missing static method: call_user_func(): Argument #1 ($callback) must be a valid callback, class stdClass does not have a method "nope"
call_user_func_array(): Argument #1 ($callback) must be a valid callback, function "undef_fn" not found or invalid function name
array_map(): Argument #1 ($callback) must be a valid callback or null, function "undef_fn" not found or invalid function name
"#.as_bytes(),
        0,
    );
}
