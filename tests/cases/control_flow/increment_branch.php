<?php
function stepTo($limit, $start) {
    $sum = 0;
    for ($i = $start; $i <= $limit; ++$i) {
        $sum += $i & 255;
        if ($i === 3) $limit = 5;
    }
    return [$sum, $i, $limit];
}
var_dump(stepTo(8, 0), stepTo("7", 5), stepTo(8.5, 7));
var_dump(stepTo(100001, 7), stepTo(9007199254740994, 9007199254740992));
$limit = 47;
$alias =& $limit;
for ($i = 0; $i < $limit; $i++) {
    if ($i === 9) $alias = 13;
}
var_dump($i);
$i = 0;
$alias =& $i;
do { ++$i; } while ($i < 42);
var_dump($alias);
unset($alias, $i);
$i = 7;
$i++;
if ($i < $i) echo "unexpected\n";
if ($i <= $i) echo $i, "\n";
$i--;
if ($i < 8) echo $i, "\n";
for ($i = 3; $i > -5; --$i) {}
var_dump($i);
$i = PHP_INT_MAX;
$i++;
if ($i < 0) echo "wrapped\n";
var_dump(is_float($i));
$i = PHP_INT_MIN;
--$i;
if ($i <= 0) var_dump(is_float($i));
