<?php
// Slices count live entries, retain shared references and leave the source cursor alone.
$shared = 'initial';
$packed = ['prefix', &$shared, 'mid', 'last'];
next($packed);
$tail = array_slice($packed, -3, -1);
$head = array_slice($packed, 0, 2, true);
$tail[0] = 'updated';
var_dump($head, $shared, key($packed), array_slice($packed, 2, 0));
var_dump(array_slice($packed, 1, PHP_INT_MAX, true), array_slice($packed, -1, -3));
unset($packed[0], $packed[2]);
var_dump(array_slice($packed, 1), array_slice($packed, 0, null, true));
$mixed = ['gone' => 0, 8 => 'skip', 'name' => &$shared, -4 => 'negative', 27 => 'last'];
unset($mixed['gone']);
foreach ([false, true] as $preserve) {
    $part = array_slice($mixed, 1, 2, $preserve);
    $part['name'] .= '!';
    $part[] = 'append';
    var_dump($part, $shared);
}

// Both directions, the short-table boundary, and a late non-integer fallback.
foreach ([2, 7, 16, 17] as $n) {
    $rows = [];
    for ($i = 0; $i < $n; ++$i) {
        $rows[($i % 2 ? -1 : 1) * ($i + 1)] = "v$i";
    }
    $rows[1] =& $shared;
    $rows[101] = 'deleted';
    unset($rows[101]);
    end($rows);
    $copy = $rows;
    ksort($rows);
    $rows[1] = "ref$n";
    var_dump(key($rows), key($copy), $copy[1], $rows);
    krsort($rows, SORT_NUMERIC);
    $rows[] = 'next';
    var_dump(array_keys($rows));
}
$rows = [PHP_INT_MIN => 0, 5 => 1, PHP_INT_MAX => 2, -3 => 3];
krsort($rows);
var_dump($rows);
$rows['extra'] = 4;
ksort($rows);
var_dump($rows);
$rows = [-5 => 'a', -2 => 'b', 1 => 'c', 4 => 'd'];
unset($rows[-2]);
end($rows);
ksort($rows);
var_dump(key($rows), $rows);
