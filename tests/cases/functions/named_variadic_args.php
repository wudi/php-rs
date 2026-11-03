<?php
// extra named args land in the variadic, but only debug_backtrace() sees them
function test($a, string ...$extra) {
    var_dump($a);
    var_dump($extra);
    var_dump(func_num_args());
    var_dump(func_get_args());
    $t = debug_backtrace()[0]["args"];
    var_dump(count($t));
}

function plain($a) {
    var_dump(debug_backtrace()[0]["args"]);
    var_dump(func_get_args());
}

test(b: 'b', a: 'a', c: 'c', extra: 'extra');
test('a', 'b', 'c', d: 'd');
plain(b: 1, a: 2);

function refs(&...$r) {
    foreach ($r as &$v) {
        $v++;
    }
}
$x = 0;
$y = 0;
refs(x: $x, y: $y);
var_dump($x, $y);
