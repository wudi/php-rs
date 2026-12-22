<?php
function accumulate($items, $total = 0) {
    $value = -1;
    try {
        foreach ($items as $value) $total += $value;
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
    return [$total, $value];
}

function subtractEach($items, $total) {
    foreach ($items as $value) $total = $total - $value;
    return [$total, $value];
}

function multiplyEach($items) {
    $product = 1;
    foreach ($items as $value) $product *= $value;
    return [$product, $value];
}

// Cross several timer polls, with holes on both sides of a poll boundary.
$items = range(1, 4099);
unset($items[0], $items[1022], $items[1024], $items[4097]);
var_dump(accumulate([]), accumulate($items), subtractEach($items, 13));
$items['tail'] = -7;
unset($items[2050]);
var_dump(accumulate($items), subtractEach($items, 13));

// A later cancellation cannot undo promotion at an overflowing prefix.
var_dump(accumulate([2, 3, -5], PHP_INT_MAX - 4));
var_dump(subtractEach([1, 2, -3], PHP_INT_MIN + 1));
var_dump(multiplyEach([2, -3, 5]), multiplyEach([2, PHP_INT_MAX, 0]));

// Consume a non-integer exactly once and expose the failing item in catch.
$x = 7;
var_dump(accumulate([1, 2, &$x, 4, '5', 6, 7]), $x);
var_dump(accumulate([1, 2, 0.5, 3]), accumulate([1, 2, [], 4]));
set_error_handler(function ($code, $message) {
    echo $message, "\n";
    var_dump(accumulate([10, 20, 30]));
});
var_dump(accumulate(['a' => 3, 'b' => 4, 'c' => '5x', 'd' => 6]));
restore_error_handler();

// Both destinations may be observable through aliases.
$sum = 0;
$copy =& $sum;
foreach ([3, 4, 5] as $v) $sum += $v;
var_dump($copy, $v);
$alias =& $v;
foreach ([6, 7, 8] as $v) $copy = $copy + $v;
var_dump($alias, $sum);
foreach ([1, 2, 3] as $same) $same += $same;
var_dump($same);

$base = 4;
foreach ([2, 3, 4] as $item) $other = $base + $item;
var_dump($base, $other, $item);
foreach ([10, 20, 30] as $item) {
    $base += $item;
    if ($base > 20) break;
}
var_dump($base, $item);
