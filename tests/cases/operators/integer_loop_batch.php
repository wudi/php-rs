<?php
function sumUp($from, $to, $sum = 0) {
    for ($i = $from; $i < $to; ++$i) {
        $sum += $i;
    }
    return [$i, $sum];
}

function sumDown($from, $to, $sum = 0) {
    for ($i = $from; $i >= $to; $i -= 3) {
        $sum = $i + $sum;
    }
    return [$i, $sum];
}

// Several timer-poll intervals, both comparison directions and both sum forms.
var_dump(sumUp(-1111, 2356), sumDown(3333, -1777));
var_dump(sumUp(5, 4), sumDown(-1, 0));

// The sum fits at the end as a mathematical integer, but an intermediate
// prefix overflows and PHP must switch to floats at that addition.
var_dump(sumUp(-5, 8, PHP_INT_MIN + 10));
var_dump(sumDown(8, -7, PHP_INT_MAX - 10));

// A step can cross the integer endpoint, and references must keep aliasing.
for ($i = PHP_INT_MAX - 8193; $i <= PHP_INT_MAX; $i += 4096) {}
var_dump($i);
$alias =& $counter;
for ($counter = 0; $counter < 2000; $counter++) {}
var_dump($alias, sumUp(1.0, 800.0));

// Registered tick callbacks remain at their original execution points.
$ticks = 0;
register_tick_function(function () use (&$ticks) { ++$ticks; });
declare(ticks=1) {
    for ($i = 0; $i < 7; ++$i) {}
}
var_dump($ticks, $i);
