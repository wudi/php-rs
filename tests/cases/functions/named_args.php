<?php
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
