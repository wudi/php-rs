#[test]
fn deprecated_nodiscard() {
    super::assert_php(
        r#"<?php
// #[\Deprecated] and #[\NoDiscard] semantics (PHP 8.4+)
#[\Deprecated(message: "use new_fn()", since: "8.4")]
function old_fn() { return 1; }

#[\Deprecated]
function plain_old() { return 2; }

#[\NoDiscard]
function compute(): int { return 42; }

echo old_fn(), "\n";
echo @old_fn(), "\n";
echo plain_old(), "\n";
compute();
$x = compute();
echo $x, "\n";
echo compute() + 1, "\n";

class Widget {
    #[\Deprecated(message: "use m2()", since: "8.5")]
    public function m() { return 3; }
    #[\NoDiscard]
    public function n(): int { return 4; }
    #[\Deprecated]
    static function s() { return 5; }
}

$w = new Widget();
echo $w->m(), "\n";
echo $w->n(), "\n";
echo Widget::s(), "\n";
$y = $w->n();
echo $y, "\n";

// multi-attribute group + named args (regression: args were dropped)
#[\Deprecated(message: "gone", since: "8.5"), \NoDiscard]
function combo(): int { return 6; }
combo();
#[\Deprecated(since: "8.1")]
function since_only() { return 7; }
echo since_only(), "\n";

// inherited deprecated method names the DECLARING class
class Base2 {
    #[\Deprecated("use next()")]
    public function old() { return 8; }
}
class Child2 extends Base2 {}
echo (new Child2())->old(), "\n";

// @ around a throwing call must not leak suppression
function thrower2() { throw new Exception("x"); }
try { @thrower2(); } catch (Exception $e) { echo "caught\n"; }
trigger_error("still shown", E_USER_WARNING);

// @ still calls the user error handler (PHP 8 semantics)
function h2($errno, $errstr) { echo "handler: $errstr\n"; return true; }
set_error_handler('h2');
echo @trigger_error("suppressed-call", E_USER_WARNING), "\n";
restore_error_handler();

// deprecated closure
$old = #[\Deprecated("old closure")] function () { return 9; };
echo $old(), "\n";
"#,
        r#"
Deprecated: Function old_fn() is deprecated since 8.4, use new_fn() in /case.php on line 12
1
1

Deprecated: Function plain_old() is deprecated in /case.php on line 14
2

Warning: The return value of function compute() should either be used or intentionally ignored by casting it as (void) in /case.php on line 15
42
43

Deprecated: Method Widget::m() is deprecated since 8.5, use m2() in /case.php on line 30
3
4

Deprecated: Method Widget::s() is deprecated in /case.php on line 32
5
4

Deprecated: Function combo() is deprecated since 8.5, gone in /case.php on line 39

Warning: The return value of function combo() should either be used or intentionally ignored by casting it as (void) in /case.php on line 39

Deprecated: Function since_only() is deprecated since 8.1 in /case.php on line 42
7

Deprecated: Method Base2::old() is deprecated, use next() in /case.php on line 50
8
caught

Warning: still shown in /case.php on line 55
handler: suppressed-call
1

Deprecated: Function {closure:/case.php:64}() is deprecated, old closure in /case.php on line 65
9
"#.as_bytes(),
        0,
    );
}

#[test]
fn nonconst_args() {
    super::assert_php(
        r#"<?php
// non-constant attribute arguments are a compile fatal
#[\Attr(1 + 2, "a" . "b", [1, 2, "k" => "v"], Attribute::TARGET_CLASS)]
class C { }
echo "const exprs ok\n";
"#,
        b"const exprs ok\n",
        0,
    );
}

#[test]
fn nonconst_fatal() {
    super::assert_php(
        r#"<?php
#[\Attr(strtoupper("x"))]
function f() { return 1; }
"#,
        r#"
Fatal error: Constant expression contains invalid operations in /case.php on line 3
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}
