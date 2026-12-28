<?php
// The high-water mark survives both in-order compaction and a reorder.
foreach ([range(0, 7), range(32, 0), [9, -1, 2, -4, 15], [-1, -3, -7]] as $keys) {
    foreach ([false, true] as $reverse) {
        $values = [];
        foreach ($keys as $key) $values[$key] = "v$key";
        unset($values[$keys[1]]);
        $values[100] = 'removed';
        unset($values[100]);
        $ref =& $values[$keys[0]];
        end($values);
        $copy = $values;
        if ($reverse) krsort($values, SORT_NUMERIC);
        else ksort($values);
        $ref = 'changed';
        $values[] = 'tail';
        var_dump(key($values), key($copy), $values[$keys[0]], $copy[$keys[0]]);
        echo json_encode(array_keys($values)), "\n";
        unset($ref);
    }
}

foreach ([[], ['a'], ['a', 'b', 'c'], [1 => 'a', 3 => 'b'], range(0, 20)] as $input) {
    $seen = [];
    $kept = array_filter($input, static function ($value) use (&$seen) {
        $seen[] = $value;
        return $value !== 'b' && $value !== 9;
    });
    $mapped = array_map(static fn($value) => "[$value]", $kept);
    echo json_encode([$seen, $kept, $mapped, array_merge(array_slice($mapped, 1), array_values($kept))]), "\n";
    $kept[] = 'after';
    var_dump(array_key_last($kept));
}

$shared = 'start';
$mixed = ['first' => &$shared, 7 => 'skip', -2 => &$shared, 'last' => 'end'];
unset($mixed[7]);
$keys = 'array_keys';
$values = 'array_values';
$projected = $values($mixed);
$projected[0] = 'new';
var_dump($keys($mixed), $keys($mixed, 'new', true), $projected, $shared);
