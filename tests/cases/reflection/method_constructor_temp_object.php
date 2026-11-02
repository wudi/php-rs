<?php
// ReflectionMethod's object argument is a borrowing temporary: the variable
// holding its handle is released before the method lookup, so a temporary
// whose only holder is the argument is destroyed right there. Its destructor
// runs, and a throwing one surfaces before "ok".
class Quiet {
    function foo() {}
    function __destruct() { echo "dtor\n"; }
}
new ReflectionMethod(new Quiet(), "foo");
echo "ok\n";

class Bomb {
    function foo() {}
    function __destruct() { throw new Exception("bomb!"); }
}
try {
    new ReflectionMethod(new Bomb(), "foo");
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
echo "still ok\n";

// a variable argument keeps its handle, so nothing is destroyed here
$held = new Quiet();
$x = new ReflectionMethod($held, "foo");
echo "held\n";
