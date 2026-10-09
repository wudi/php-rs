<?php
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
