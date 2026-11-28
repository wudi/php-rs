<?php
function checked_assoc_nul_lookup(array $items) {
    return $items["value\0key"];
}

function checked_assoc_add(array $items, int $delta) {
    $items['counter'] += $delta;
    return $items['counter'];
}

function checked_assoc_flag(array $items) {
    return $items['flag'];
}

function checked_assoc_loop(array $items, int $rounds): int {
    hrtime(true);
    $snapshot = $items;
    for ($i = 0; $i < $rounds; ++$i) {
        $items['counter'] += 1;
    }
    return $items['counter'] - $snapshot['counter'];
}

$items = ["value\0key" => -0.0, 'counter' => 7, 'flag' => true];
$lookup = 'checked_assoc_nul_lookup';
$add = 'checked_assoc_add';
$flag = 'checked_assoc_flag';
for ($i = 0; $i < 24; ++$i) {
    $lookup($items);
    $add($items, 3);
    $flag($items);
}
var_dump(checked_assoc_nul_lookup($items));
var_dump(checked_assoc_add($items, 3), $items['counter']);
$linked = 13;
$reference = ['counter' => &$linked];
var_dump(checked_assoc_add($reference, 4), $linked);
var_dump(checked_assoc_add(['counter' => PHP_INT_MAX], 1));
set_error_handler(function ($kind, $message) {
    echo $message, "\n";
    return true;
});
var_dump(checked_assoc_flag(['other' => false]));
restore_error_handler();
var_dump(checked_assoc_loop($items, 100), $items['counter']);
