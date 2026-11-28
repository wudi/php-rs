<?php
function checked_packed_store(array $items, int $index, int $value) {
    $items[$index] = $value;
    return $items[$index];
}

function checked_packed_add(array $items, int $index, int $value) {
    $items[$index] += $value;
    return $items[$index];
}

function checked_float_store(array $items, int $index, float $value): float {
    $items[$index] = $value;
    return $items[$index];
}

function checked_increment_packed(array $items, int $length): int {
    hrtime(true);
    $snapshot = $items;
    for ($i = 0; $i < $length; ++$i) {
        $items[$i] += 1;
    }
    $last = $length - 1;
    return $items[$last] - $snapshot[$last];
}

$items = [4, 5, 6];
$floats = [1.0, 2.0];
$store = 'checked_packed_store';
$add = 'checked_packed_add';
$floatStore = 'checked_float_store';
for ($i = 0; $i < 24; ++$i) {
    $store($items, 1, 8);
    $add($items, 1, 8);
    $floatStore($floats, 1, -0.0);
}
var_dump(checked_packed_store($items, 1, 8), checked_packed_add($items, 1, 8), $items[1]);
var_dump(checked_float_store($floats, 1, -0.0), $floats[1]);
var_dump(checked_packed_store($items, 5, 99), count($items));
$linked = 14;
$references = [4, &$linked, 6];
var_dump(checked_packed_store($references, 1, 31), $linked);
var_dump(checked_packed_add([4, PHP_INT_MAX, 6], 1, 1));
$range = range(1, 100);
var_dump(checked_increment_packed($range, 100), $range[99]);
