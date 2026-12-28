<?php
// Returning the only row and rejecting the last row both yield fresh lists.
function showList(array $values): void {
    var_dump(key($values), current($values));
    $values[] = 'next';
    var_dump($values);
}
$map = static fn($s) => strtoupper($s);
$keep = static fn($s) => $s !== 'drop';
foreach (['a', 'a,drop', 'a,b,drop', 'drop,b', 'a,drop,b', 'drop'] as $text) {
    showList(array_map($map, explode(',', $text)));
    showList(array_filter(explode(',', $text), $keep));
}
$list = ['one', 'gone'];
next($list);
unset($list[1]);
showList(array_map($map, $list));
showList(array_filter($list, $keep));
var_dump($list, key($list));
$ref = 'old';
$items = [&$ref];
$result = array_map(static fn($v) => $v . '!', $items);
$ref = 'changed';
var_dump($items, $result, array_merge($items, [8 => &$ref]));

// Captured arguments remain a snapshot of the input after the last callback.
$seen = [];
$mapped = array_map(static function ($s) use (&$seen) {
    $seen[] = debug_backtrace()[1]['args'][1];
    return strtoupper($s);
}, explode(',', 'row'));
$filtered = array_filter(explode(',', 'a,drop'), static function ($s) use (&$seen) {
    if ($s === 'drop') $seen[] = debug_backtrace()[1]['args'][0];
    return $s === 'a';
});
var_dump($seen, $mapped, $filtered);
