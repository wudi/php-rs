<?php
// Warming with small integers must not change promotion or error behavior.
function combineProducts($a, $b, $c, $d) {
    return $a * $b + $c * $d - 7;
}
function compareProducts($a, $b, $c, $d) {
    return $a * $b <= $c + $d;
}
function nestedProducts($a, $b) {
    return combineProducts($a, $b, 4, 2);
}
function caseString($v, $prefix) {
    return match ($v) {
        $prefix . 'a' => 11, $prefix . 'b' => 22, default => 33,
    };
}
function summarize($a, $b, $c, $d) {
    return [combineProducts($a, $b, $c, $d), compareProducts($a, $b, $c, $d),
            nestedProducts($a, $b)];
}
for ($i = 1; $i < 300; ++$i) {
    summarize($i, 5, 9, -3);
    caseString('xa', 'x');
}
foreach ([
    [0, PHP_INT_MIN, 1, 1],
    [PHP_INT_MIN, 1, 0, 2],
    [PHP_INT_MIN, -1, 1, 1],
    [PHP_INT_MAX, 1, 1, 1],
    [PHP_INT_MAX, 2, -1, -2],
    [-3037000499, 3037000499, 0, 0],
    [3037000500, 3037000500, 3, -4],
    [-9, -17, PHP_INT_MAX, 2],
    [1.25, -3, 8, 9], ['12', '3', 4, 5],
] as $row) {
    var_dump(summarize(...$row));
}
try { summarize([], 1, 2, 3); } catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(caseString('tagb', 'tag'), caseString('none', 'tag'), summarize(2, 3, 4, 5));
