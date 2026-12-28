<?php
// Exercise each transition from a dense prefix to key-preserving filtering.
foreach ([[], ['a'], ['b', 'c'], ['d'], ['a', 'b', 'c', 'd']] as $reject) {
    $seen = [];
    $kept = array_filter(explode(',', 'a,b,c,d'), static function ($v) use ($reject, &$seen) {
        $seen[] = $v;
        return !in_array($v, $reject, true);
    });
    $kept[] = 'tail';
    echo json_encode([$seen, key($kept), $kept, array_map('strtoupper', $kept)]), "\n";
}

try {
    array_filter(range(0, 6), static function ($v) {
        echo $v;
        if ($v === 4) throw new RuntimeException('stop');
        return $v !== 2;
    });
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

function advancedList() {
    $a = range(0, 4);
    unset($a[4]);
    end($a);
    return $a;
}
$kept = array_filter(advancedList(), static fn($v) => true);
$kept[] = 'next';
var_dump(key($kept), array_key_last($kept));

// The callback can retain a snapshot of the builtin frame.
$saved = null;
$result = array_filter(range(1, 3), static function ($v) use (&$saved) {
    $saved ??= debug_backtrace(0, 2)[1]['args'][0];
    return true;
});
$result[0] = 'new';
var_dump($saved, $result);

// Moving mixed buckets must preserve references, objects and the append index.
$ref = 'before';
$object = new stdClass();
$rows = [17 => &$ref, -8 => $object, 3 => &$ref, 90 => 'gone'];
unset($rows[90]);
end($rows);
ksort($rows);
$rows[3] = 'after';
var_dump(key($rows), $rows[17], $ref, $rows[-8] === $object);
krsort($rows, SORT_NUMERIC);
$rows[] = 'tail';
var_dump(array_keys($rows), key($rows), $rows[-8] === $object);
