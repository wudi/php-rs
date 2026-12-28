<?php
declare(strict_types=1);

// Packed offsets survive holes, skipped rows, and writes to the caller's copy.
function retainParts(array $parts, string $reject): array {
    return array_filter($parts, static fn(string $s): bool => $s !== $reject);
}
$parts = ["α", "gone", "b\0c", "", "last"];
unset($parts[1]);
for ($i = 0; $i < 100; ++$i) {
    $filtered = retainParts($parts, "");
}
$filtered[] = "next";
var_dump(array_map('bin2hex', $filtered));
$seen = [];
$selected = array_filter($parts, static function ($s) use (&$parts, &$seen) {
    $seen[] = bin2hex($s);
    $parts['extra'] = 'outside';
    unset($parts[4]);
    return $s !== '';
});
var_dump($seen, array_keys($selected), array_keys($parts));

// A callback can change a later reference and the selected bucket remains an alias.
$current = 2;
$input = [1, &$current, 3];
$selected = array_filter($input, static function ($n) use (&$current) {
    if ($n === 1) $current = 7;
    return $n >= 7;
});
$current = 8;
var_dump($selected, array_map(null, $input, ['one']));
var_dump(array_map(static fn($a, $b) => [$a, $b], [1], [2, 3]));

set_error_handler(static function ($level, $message) {
    echo $level, ' ', $message, "\n";
    return true;
});
var_dump(array_filter([1, 2], static function (&$n) { return ++$n === 2; }));
restore_error_handler();

try {
    array_filter([1], static fn($v) => true, '0');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    array_map(static function (string $s) {
        return array_filter([$s], static function ($value) {
            throw new RuntimeException(bin2hex($value));
        });
    }, ["é\0"]);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
    foreach ($e->getTrace() as $frame) {
        if (in_array($frame['function'], ['array_filter', 'array_map'], true)) {
            echo $frame['function'], "\n";
        }
    }
}

// Exercise the pooled argument store again after both kinds of unwind.
var_dump(array_map(static fn(string $s): string => strtoupper($s), ['ok']));
var_dump(substr_replace("a\0b", "é", 1, 1), array_filter([0, 1, '0', 'x']));
