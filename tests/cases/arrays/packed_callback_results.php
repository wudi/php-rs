<?php
$offset = 3;
$map = static fn(int $n) => $n + $offset;
foreach ([[], [0], [1, 2], range(0, 32), [0 => 0, 2 => 2, 6 => 6]] as $input) {
    $mapped = array_map($map, $input);
    foreach ([0, 1, 7] as $skip) {
        $kept = array_filter($mapped, static fn($n) => !$skip || $n % $skip);
        $kept[] = 'end';
        echo json_encode([array_keys($kept), array_values($kept)]), "\n";
    }
}
$shared = 4;
$input = [1, &$shared, 3];
$mapped = array_map(function ($n) use (&$shared) {
    ++$shared;
    return $n;
}, $input);
$filtered = array_filter($input, static fn($n) => $n > 1);
$shared = 20;
var_dump($mapped, $filtered, array_slice(array_merge($mapped, $filtered), -3, 2, true));

foreach (['array_map', 'array_filter'] as $operation) {
    $calls = [];
    $cb = static function ($n) use (&$calls) {
        $calls[] = $n;
        if ($n === 10) throw new LogicException('stop');
        return $n;
    };
    try {
        $input = range(1, 16);
        if ($operation === 'array_map') array_map($cb, $input);
        else array_filter($input, $cb);
    } catch (LogicException $e) {
        echo $operation, ' ', $e->getMessage(), ' ', implode(',', $calls), "\n";
    }
}
var_dump(array_map('strlen', ['x', 'ab', 'cde']), array_map($map, [7, 8]));

// Later callbacks must see writes through a shared reference, even when
// the original list has been separated by a write to the caller's variable.
$next = 4;
$input = [1, &$next, 8];
$result = array_map(static function ($n) use (&$next, &$input) {
    if ($n === 1) {
        $next = 5;
        $input[] = 9;
    }
    return array_filter([$n, 0, $n + 1], static fn($v) => $v);
}, $input);
var_dump($result, $input);
