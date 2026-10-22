<?php
// The fatal error's trace shows the frames above the allocating builtin.
function f($n) {
    return str_repeat("x", $n);
}
function g() {
    return f(20 * 1024 * 1024);
}
ini_set('memory_limit', '8M');
$z = g();
