<?php
function checked_foreach_sum(array $items) {
    hrtime(true);
    $sum = 0;
    foreach ($items as $index => $value) {
        $sum += $value + $index;
    }
    return $sum;
}

var_dump(checked_foreach_sum(range(1, 120)));
$mixed = array_fill(0, 120, 2);
$mixed[75] = 3.5;
var_dump(checked_foreach_sum($mixed));
$linked = 7;
$references = array_fill(0, 120, 2);
$references[75] =& $linked;
var_dump(checked_foreach_sum($references), $linked);
