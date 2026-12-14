<?php
function checked_foreach_total(array $items) {
    $sum = 0;
    foreach ($items as $index => $value) {
        $sum += $value + $index;
    }
    return $sum;
}

function checked_foreach_snapshot(array $items, array $copy): int {
    $sum = 0;
    foreach ($items as $value) {
        $copy[1] = 99;
        $sum += $value;
    }
    return $sum * 100 + $copy[1];
}

var_dump(checked_foreach_total(range(1, 120)));
$mixed = array_fill(0, 120, 2);
$mixed[110] = 3.5;
var_dump(checked_foreach_total($mixed));
$linked = 7;
$references = array_fill(0, 120, 2);
$references[110] =& $linked;
var_dump(checked_foreach_total($references), $linked);
$original = [1, 2, 3];
var_dump(checked_foreach_snapshot($original, $original), $original[1]);
