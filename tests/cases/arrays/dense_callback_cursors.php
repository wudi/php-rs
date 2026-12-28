<?php
// A list can be dense even when its cursor and next free index are stale.
function denseInput() {
    $values = explode(',', 'a,b,c,d');
    end($values);
    unset($values[3]);
    return $values;
}

foreach (['', 'a', 'b', 'c'] as $reject) {
    $seen = [];
    $out = array_filter(denseInput(), static function ($value) use ($reject, &$seen) {
        $seen[] = $value;
        return $value !== $reject;
    });
    $out[] = 'next';
    var_dump(implode('', $seen), key($out), array_keys($out), array_values($out));
}

// The last callback may retain the entire input even when it rejects its row.
$saved = null;
$out = array_filter(explode(',', 'a,b,c'), static function ($v) use (&$saved) {
    if ($v !== 'c') return true;
    $saved = debug_backtrace(0, 2)[1]['args'][0];
    return false;
});
$out[] = 'changed';
var_dump($saved, $out);

$n = 7;
$one = [&$n];
$mapped = array_map(static function ($v) use (&$n) {
    $n++;
    return $v;
}, $one);
var_dump($mapped, $one);
$keys = 'array_keys';
foreach ([[], $one, denseInput(), [0 => 'a', 2 => 'b'], ['01' => 1, -2 => 2]] as $a) {
    var_dump($keys(array: $a), array_keys($a, 1, true));
}
