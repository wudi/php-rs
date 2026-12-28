<?php
function showFiltered(array $a): void {
    $first = [key($a), current($a)];
    $a[] = 'tail';
    echo json_encode([$first, $a]), "\n";
}

$seen = [];
$keep = static function ($v) use (&$seen) {
    $seen[] = $v;
    $original = $v;
    $v = 'changed';
    return $original !== 'skip';
};
showFiltered(array_filter([], $keep));
foreach (['yes', 'skip', 'yes,skip', 'skip,yes', 'skip,skip', 'skip,a,skip,b,skip,skip'] as $s) {
    showFiltered(array_filter(explode(',', $s), $keep));
}
var_dump($seen);

// Exercise either side of the streaming cutoff and a long accepted prefix.
foreach ([[8, 0], [9, 0], [95, 94], [200, 136], [200, 135]] as [$n, $start]) {
    $calls = 0;
    $result = array_filter(range(0, $n - 1), static function ($v) use ($start, &$calls) {
        ++$calls;
        return $v < $start || ($v - $start) % 3 === 1;
    });
    $result[] = 'tail';
    echo json_encode([$calls, key($result), array_keys($result)]), "\n";
}
showFiltered(array_filter(range(1, 64), static fn($v) => false));
foreach ([8, 9, 64] as $n) {
    // PHP switches to mixed storage for a first key beyond the initial capacity.
    debug_zval_dump(array_filter(range(1, $n), static fn($v) => $v === $n));
}

// Keep the complete input on the last call, after several rejected rows.
$saved = null;
$result = array_filter(explode(',', 'a,b,c,d,e'), static function ($v) use (&$saved) {
    if ($v === 'e') $saved = debug_backtrace(0, 2)[1]['args'][0];
    return $v === 'b' || $v === 'd' ? 'keep' : '0';
});
$result[1] = 'written';
showFiltered($result);
var_dump($saved);

$shared = 'start';
$items = [0 => 'gone', 1 => &$shared, 3 => 'three', '03' => &$shared, 7 => 'seven'];
unset($items[0]);
$keys = array_filter($items, static function ($k) use (&$items) {
    unset($items[$k]);
    return $k !== 3;
}, ARRAY_FILTER_USE_KEY);
$both = array_filter($keys, static function ($v, $k) use (&$shared) {
    echo "$k=$v\n";
    $shared = 'updated';
    return $k !== 7;
}, ARRAY_FILTER_USE_BOTH);
$both[1] = 'written';
var_dump($items, $keys, $both, $shared);

$holes = range(0, 12);
unset($holes[0], $holes[4], $holes[10]);
showFiltered(array_filter($holes, static fn($v) => $v !== 6));
showFiltered(array_filter([0, false, '0', 3, '', 'ok', null]));

// The next callback sees one result owner for each earlier accepted string.
$text = str_repeat('abc', 5);
$i = 0;
$kept = array_filter(array_fill(0, 5, $text), static function ($v) use (&$i) {
    debug_zval_dump($v);
    return ++$i % 2 === 0;
});
var_dump($kept);
$i = 0;
$kept = array_filter(array_fill(0, 9, $text), static function ($v) use (&$i) {
    debug_zval_dump($v);
    return ++$i !== 7;
});
showFiltered($kept);
$kept = array_filter(array_fill(0, 2, $text), static function ($v) {
    debug_zval_dump($v);
    return true;
});
showFiltered($kept);
