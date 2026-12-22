<?php
// C1 regression: branch subjects, case order, and live-CV mutation.
$emit = function (string $name, $value): void {
    echo $name, '=', var_export($value, true), "\n";
};

$values = ['01', '1e0', 1, 1.0, true, null, NAN];
foreach ($values as $value) {
    $emit('match-' . var_export($value, true), match ($value) {
        '01' => 's01', '1e0' => 'sci', 1 => 'int', 1.0 => 'float',
        true => 'true', null => 'null', NAN => 'nan', default => 'other',
    });
    $result = 'other';
    switch ($value) {
        case '01': $result = 's01'; break;
        case '1e0': $result = 'sci'; break;
        case 1: $result = 'int'; break;
        case 1.0: $result = 'float'; break;
        case true: $result = 'true'; break;
        case null: $result = 'null'; break;
        case NAN: $result = 'nan'; break;
    }
    $emit('switch-' . var_export($value, true), $result);
}

$calls = 0;
$helper = function (&$value) use (&$calls): int {
    ++$calls;
    $value = 2;
    return 12;
};
$x = 1;
$emit('live-cv', [match ($x) { $helper($x) => 'helper', 1 => 'one', 2 => 'two', default => 'other' }, $x, $calls]);
$emit('fixed-return', [match (1) { (function () use (&$calls): int { ++$calls; return 12; })() => 'helper', 1 => 'one', default => 'other' }, $calls]);

$log = [];
$x = 2;
$emit('case-order', [match ($x) {
    (function () use (&$log) { $log[] = 'a'; return 1; })() => 'a',
    (function () use (&$log) { $log[] = 'b'; return 2; })() => 'b',
    default => 'd',
}, $log]);
