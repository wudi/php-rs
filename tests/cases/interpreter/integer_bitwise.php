<?php
function owned_bitwise($a, $b) {
    $mask = $a & $b;
    $blend = $a | $b;
    $blend ^= $mask;
    return $blend;
}

for ($i = 0; $i < 128; $i++) {
    $value = owned_bitwise($i, -17);
}
var_dump($value, owned_bitwise(PHP_INT_MAX, -1), owned_bitwise(PHP_INT_MIN, 1));
