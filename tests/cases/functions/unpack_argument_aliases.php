<?php
function prefixMixed($a, &$b, $c = 9) {
    $b += $a;
    return $b + $c;
}
function invokeMixed($fn, $i) {
    $v = 2;
    $named = $fn(b: $v, a: $i);
    $unpacked = $fn(...[$i, &$v]);
    $mixed = $fn($i, ...['b' => &$v], c: 4);
    return [$named, $unpacked, $mixed, $v];
}
for ($i = 0; $i < 300; ++$i) {
    $last = invokeMixed('prefixMixed', $i);
}
var_dump($last);

function unpackSparse($a, &$b) {
    $b += $a;
    return $b;
}
function unpackValues($a, $b) {
    $b += $a;
    return $b;
}
$sparse = [3, 42, 7];
unset($sparse[1]);
$copy = $sparse;
var_dump(unpackValues(...$sparse), unpackSparse(...$sparse), $sparse, $copy);

$named = ['a' => 4, 'unused' => 0, 'b' => 6];
unset($named['unused']);
$alias =& $named;
var_dump(unpackSparse(...$alias), $named);

$value = 8;
$list = [5, &$value];
var_dump(unpackValues(...$list), $value, unpackValues(...[5, &$value]), $value);
var_dump(unpackSparse(...$list), $value, unpackSparse(...[5, &$value]), $value);
