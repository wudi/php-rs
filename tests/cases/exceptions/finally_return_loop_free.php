<?php
// ZEND_HANDLE_EXCEPTION moves a throwing loop-var free to the loop's own
// FE_FREE, so a finally that already ran does not run again (try_finally_012).
class A {
    public $x = 1;
    function __destruct() {
        throw new Exception("from dtor");
    }
}
function foo() {
    foreach (new A() as $a) {
        try {
            return $a;
        } catch (Exception $e) {
            echo "exception in foo\n";
        } finally {
            echo "finally\n";
        }
    }
}
try {
    foo();
} catch (Exception $e) {
    echo "exception in main\n";
}
