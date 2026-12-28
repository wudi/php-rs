<?php
// Keep a callback argument alive past the last call and mutate the result.
foreach ([false, true] as $retain) {
    $saved = [];
    $map = static function ($s) use ($retain, &$saved) {
        if ($retain) $saved[] = debug_backtrace()[1]['args'][1];
        return [$s];
    };
    $keep = static function ($s) use ($retain, &$saved) {
        if ($retain && $s === 'no') $saved[] = debug_backtrace()[1]['args'][0];
        return $s !== 'no';
    };
    $mapped = array_map($map, explode(',', 'one'));
    $mapped[0][] = 'changed';
    foreach (['yes,no', 'yes,yes,no', 'no,yes', 'yes,no,yes', 'yes', 'no'] as $csv) {
        $result = array_filter(explode(',', $csv), $keep);
        $result[] = 'tail';
        echo json_encode([key($result), $result]), "\n";
    }
    var_dump($mapped, $saved);
}
$input = ['one'];
$mapped = array_map(static fn($s) => strtoupper($s), array_values($input));
var_dump($mapped, $input);

foreach ([2, 8, 16, 17] as $n) {
    $alias = 'old';
    $a = [];
    for ($i = $n; $i > 1; --$i) $a[$i * 7] = (object)['i' => $i];
    $a[-2] =& $alias;
    $a[500] = 'deleted';
    unset($a[500]);
    end($a);
    $copy = $a;
    ksort($a);
    $a[-2] = 'new';
    var_dump(key($a), key($copy), $alias, $a[14] === $copy[14]);
    krsort($a, SORT_NUMERIC);
    $a[] = 'tail';
    echo json_encode(array_keys($a)), "\n";
    unset($alias);
}
