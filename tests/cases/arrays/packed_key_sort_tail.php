<?php
// Sorting a packed table preserves the surviving keys and the next append
// index. A separated copy keeps its own pointer and shares referenced values.
foreach ([SORT_REGULAR, SORT_NUMERIC, SORT_STRING, SORT_NUMERIC | SORT_FLAG_CASE] as $flags) {
    $tail = 12;
    $a = range(0, 13);
    $a[12] =& $tail;
    unset($a[0], $a[3], $a[11], $a[13]);
    end($a);
    $copy = $a;
    ksort($a, $flags);
    $tail = 99;
    var_dump(key($a), key($copy), array_keys($a), end($a), array_pop($a), key($a));
    $a[] = 'next';
    var_dump(array_key_last($a), $copy[12]);
    krsort($a, $flags);
    var_dump(key($a), end($a), array_pop($a), key($a));
    unset($a, $copy, $tail);
}

// A trivial key sort leaves the pointer exhausted. The first pop rewinds
// to an empty table, and a later append uses the removed numeric key.
$a = [2 => 'only'];
next($a);
ksort($a);
var_dump(key($a), array_pop($a), end($a), array_pop($a));
$a[] = 'again';
var_dump($a);

$a = ['a' => null, 7 => 8, 'tail' => 9];
unset($a[7]);
var_dump(end($a), array_pop($a), key($a), end($a), array_pop($a), end($a));

// The general comparison path still permits reentrant writes.
$a = [3, 2, 1, 0];
unset($a[3]);
uksort($a, function ($x, $y) use (&$a) {
    $a[20] = 4;
    return $y <=> $x;
});
$a[] = 4;
var_dump($a);
unset($a[4]);
asort($a);
$a[] = 5;
var_dump(key($a), $a);
