<?php
declare(strict_types=1);

// The callback's caller must keep the original argument vector during reentry.
function project(array $items, string $exclude): array {
    $prefix = "π\0";
    $values = array_map(static function (string $s) use ($prefix): string {
        $frame = debug_backtrace(0, 2)[1];
        return $prefix . $s . ':' . $frame['function'] . ':' . count($frame['args'][1]);
    }, $items);
    return array_filter($values, static fn($s) => !str_contains($s, $exclude));
}
foreach ([['a'], ['a', 'b', 'c'], ['b', 'a', 'b', 'c'], [0 => 'a', 2 => 'c']] as $items) {
    $result = project($items, 'b:');
    $result[] = 'tail';
    var_dump(array_map('bin2hex', $result));
}

// Keep the callback arguments live across a write to a later referenced row.
$end = 4;
$rows = [1, 2, &$end];
$mapped = array_map(static function (int $v) use (&$end): int {
    $end += $v;
    return $v;
}, $rows);
var_dump($mapped, $end);

set_error_handler(static function (int $level, string $message): bool {
    echo $level, ' ', $message, "\n";
    var_dump(array_map('strlen', ["a\0b", "é"]));
    return true;
});
var_dump(array_map(static function (&$x) { return ++$x; }, [3]));
restore_error_handler();

try {
    array_filter(['x'], static fn($v) => true, '1');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    array_map(static function ($v) use ($rows) {
        return array_filter($rows, static function ($n) use ($v) {
            if ($n === $v) throw new RuntimeException("stop $v");
            return true;
        });
    }, [2]);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(project(['again'], '!'));
