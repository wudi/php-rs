<?php
// Assigning the by-value result of a call to a reference: the target is
// assigned through (notice), it does not become a reference to the result.
function bar_global() {
    static $n = 0;
    return 'bar:' . ++$n;
}
function bar_static() {
    static $bar_value;
    if (!isset($bar_value)) {
        $bar_value = &bar_global();
    }
    return $bar_value;
}
var_dump(bar_static());
var_dump(bar_static());

// A by-reference return does bind the reference.
function &by_ref() {
    static $v = "ref";
    return $v;
}
$r = &by_ref();
var_dump($r);
$r = "changed";
var_dump(by_ref());
