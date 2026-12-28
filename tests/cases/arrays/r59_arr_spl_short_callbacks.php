<?php
// The first accepted string contributes a result owner only on later calls.
foreach ([true, false] as $keepFirst) {
    $i = 0;
    $kept = array_filter(array_fill(0, 2, str_repeat('ab', 5)),
        static function ($s) use (&$i, $keepFirst) {
            debug_zval_dump($s);
            return $i++ === 0 ? $keepFirst : !$keepFirst;
        });
    $kept[] = 'next';
    var_dump(key($kept), $kept);
}

// Both calls see the original arguments, including a retained last snapshot.
foreach ([false, true] as $retain) {
    $saved = null;
    $out = array_map(static function ($s) use (&$saved, $retain) {
        if ($retain && $s === 'second') {
            $saved = debug_backtrace(0, 2)[1]['args'][1];
        }
        return [$s];
    }, explode(',', 'first,second'));
    $out[0][] = 'changed';
    var_dump($out, $saved);
}

$second = 'old';
var_dump(array_map(static function ($s) use (&$second) {
    $second = 'new';
    return $s;
}, ['first', &$second]));

// A mixed table can have just the same keys as a list after a deletion.
foreach ([1, 2] as $size) {
    $mixed = ['removed' => 0] + range(1, $size);
    unset($mixed['removed']);
    debug_zval_dump(array_map(static fn($n) => $n + 10, $mixed));
    debug_zval_dump(array_map('strval', $mixed));
}

class MappedRow {
    function __destruct() { echo "released\n"; }
}
try {
    array_map(static function ($s) {
        if ($s === 'second') throw new Exception('stop');
        return new MappedRow;
    }, explode(',', 'first,second'));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// A pop resets the append index but leaves the source's larger capacity.
function shrunkPair() {
    $a = range(0, 15);
    while (count($a) > 2) array_pop($a);
    return $a;
}
$mapped = array_map(static fn($v) => $v + 1, shrunkPair());
$filtered = array_filter(shrunkPair(), static fn($v) => true);
$mapped[10] = $filtered[10] = 'tail';
debug_zval_dump($mapped, $filtered);
