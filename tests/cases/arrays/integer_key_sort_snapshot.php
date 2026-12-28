<?php
declare(strict_types=1);

foreach ([2, 3, 8, 16, 17] as $size) {
    $rows = [];
    for ($i = 0; $i < $size; ++$i) {
        $key = $i % 2 ? -$i : $i * 3;
        $rows[$key] = "v$i";
    }
    next($rows);
    $copy = $rows;
    var_dump(ksort($rows), key($rows), key($copy), json_encode($rows));
    var_dump(krsort($rows, SORT_NUMERIC), key($rows), json_encode($rows));
    $rows[] = 'tail';
    var_dump(array_key_last($rows));
}

$shared = 'before';
$rows = [PHP_INT_MAX => &$shared, 0 => 'zero', PHP_INT_MIN => &$shared, -1 => 'minus'];
$alias =& $rows;
$copy = $rows;
ksort($rows, SORT_NUMERIC);
$alias[PHP_INT_MIN] = 'changed';
var_dump(array_keys($rows), $rows[PHP_INT_MAX], $copy[PHP_INT_MIN], $shared);
krsort($alias);
var_dump(array_keys($rows), array_keys($copy));

// A packed array with a hole becomes a hash table. Keep the surviving keys,
// reset the internal pointer, and retain the referenced bucket.
$rows = ['a', 'b', &$shared, 'd'];
unset($rows[1]);
end($rows);
ksort($rows);
var_dump(key($rows), array_keys($rows));
foreach ($rows as $key => &$value) {
    $value .= $key;
}
unset($value);
var_dump($shared, $rows);
krsort($rows);
$rows[] = 'next';
var_dump($rows);

// String comparison and user comparison still use the regular comparator.
$rows = [2 => 'b', 10 => 'a', 1 => 'c'];
ksort($rows, SORT_STRING);
var_dump(array_keys($rows));
uksort($rows, static function ($left, $right) use (&$rows) {
    echo "$left,$right ", implode(',', array_keys($rows)), "\n";
    return $left <=> $right;
});
var_dump($rows);
