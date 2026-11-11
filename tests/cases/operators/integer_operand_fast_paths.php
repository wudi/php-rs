<?php
function integer_ops($x, $y) {
    return [$x + $y, $x - $y, $x * $y, $x & $y, $x | $y, $x ^ $y, $x < $y, $x <= $y];
}
function integer_value($x) { return $x; }
foreach ([PHP_INT_MIN, PHP_INT_MAX, -129, -1, 0, 1, 127] as $x) {
    foreach ([-1, 0, 1, 7] as $y) var_dump(integer_ops($x, $y));
    var_dump($x + 1, 1 + $x, $x - 1, 1 - $x, $x * 7, 7 * $x,
        $x & 7, 7 & $x, $x | 7, 7 | $x, $x ^ 7, 7 ^ $x,
        $x < 7, 7 < $x, $x <= 7, 7 <= $x,
        integer_value($x) & 7, integer_value($x) + 1);
}
$x = 11;
$r =& $x;
var_dump(integer_ops($r, 7), $r & 7);
$x = '12';
var_dump(integer_ops($r, 7));
var_dump('12' & '7', '12' | '7', '12' ^ '7');
$x = 1.5;
var_dump($x + 1, $x * 7, $x < 7);
$a = [-1 => 'negative', 0 => 'zero', 2 => 'two', PHP_INT_MAX => 'max'];
foreach ([-1, 0, 2, PHP_INT_MAX] as $key) {
    var_dump($a[$key], isset($a[$key]), array_key_exists($key, $a));
    $copy = $a;
    $copy[$key] = 'changed';
    var_dump($a[$key], $copy[$key]);
    unset($copy[$key]);
    var_dump(isset($copy[$key]));
}
