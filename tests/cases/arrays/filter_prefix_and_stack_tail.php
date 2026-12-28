<?php
// A rejected row ends the dense prefix. Later matches retain their original keys.
foreach (['a', 'b', 'd', 'z'] as $reject) {
    $seen = [];
    $result = array_filter(explode(',', 'a,b,c,d'), static function ($value) use ($reject, &$seen) {
        $seen[] = $value;
        return $value !== $reject;
    });
    $mapped = array_map(static fn($v) => strtoupper($v), $result);
    $tail = array_slice($mapped, -2, null, true);
    $head = array_diff_key($mapped, $tail);
    $result[] = 'next';
    var_dump(implode('', $seen), key($result), array_keys($result),
        array_replace($head, $tail), array_merge($head, $tail));
}

$snapshot = null;
$kept = array_filter(explode(',', 'first,last'), static function ($value) use (&$snapshot) {
    if ($value === 'first') return true;
    $snapshot = debug_backtrace(0, 2)[1]['args'][0];
    return false;
});
$kept[] = 'replacement';
var_dump($snapshot, $kept);

// Popping a tail resets the cursor but only rolls back the matching append index.
function popAndAppend(array $a) {
    $copy = $a;
    var_dump(end($a), key($a), array_pop($a), key($a));
    $a[] = 'new';
    var_dump($a, $copy);
}
popAndAppend([]);
popAndAppend(['a', 'b', 'c']);
$sparse = range(0, 6);
unset($sparse[0], $sparse[3], $sparse[5], $sparse[6]);
popAndAppend($sparse);
popAndAppend(['front' => 1, 17 => 'end']);
popAndAppend([17 => 'front', 'tail' => false]);
popAndAppend([-8 => 1, -3 => null]);

$ref = 'before';
$stack = ['head' => 1, 'tail' => &$ref];
$popped = array_pop($stack);
$ref = 'after';
var_dump($popped, $ref, $stack);
$stack['self'] = &$stack;
var_dump(array_pop($stack), $stack);
