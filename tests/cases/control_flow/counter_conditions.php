<?php
function downTo($start, $end) {
    $sum = 0;
    for ($i = $start; $i >= $end; --$i) {
        $sum += $i;
        if ($i === 6) $end = 3;
    }
    return [$i, $sum, $end];
}
var_dump(downTo(12, 0), downTo(5, '2'), downTo(5, 2.5));
var_dump(downTo(PHP_INT_MIN + 2, PHP_INT_MIN + 1));
function countBack($n) {
    $bound = -1;
    $trace = [];
    do {
        if ($n === 6) $bound = '1';
        if ($n === 5) $bound = 2;
        $trace[] = $n;
        $n--;
    } while ($n > $bound);
    return [$trace, $n];
}
var_dump(countBack(8));
$end = 0;
$alias =& $end;
for ($i = 40; $i > $end; $i--) {
    if ($i === 31) $alias = 27;
}
var_dump($i, $end);
unset($alias, $end);
$i = 12;
$alias =& $i;
for (; $i >= 0; $i--) {
    if ($i === 7) $alias = 3;
}
var_dump($i, $alias);
unset($i, $alias);
$visits = 0;
for ($i = 90000; $i > 0; --$i) {
    if ($i % 3 === 0) continue;
    ++$visits;
}
var_dump($visits, $i);
$i = PHP_INT_MIN;
do { --$i; } while ($i > 0);
var_dump(is_float($i));
$i = 7;
do { ++$i; } while ($i < $i);
var_dump($i);
$i = 9;
do { --$i; } while ($i > $i);
var_dump($i);
$limit = 2;
eval('for ($i = 5; $i >= $limit; --$i) echo $i, " ";');
var_dump($i, $limit);
