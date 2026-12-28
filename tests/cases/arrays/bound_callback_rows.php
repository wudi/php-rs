<?php
declare(strict_types=1);

function applyRows(array $rows, Closure $map, Closure $keep): array {
    return [array_map($map, $rows), array_filter($rows, $keep)];
}

// Internal calls use weak conversion even with a strict caller. Warm the
// singleton and packed paths before alternating callbacks and row shapes.
$twice = static fn(int $n): int => $n * 2;
$odd = static fn(int $n): bool => ($n & 1) !== 0;
for ($i = 0; $i < 160; ++$i) {
    applyRows(['3'], $twice, $odd);
}
$rows = ['1', '2', '3', '4', '5'];
unset($rows[1]);
var_dump(applyRows($rows, $twice, $odd), applyRows(['8'], $twice, $odd));

class RowReader {
    public function __construct(private int $base) {}
    public function reader(): Closure {
        return function (int $n): int {
            if ($n === 3) {
                $trace = debug_backtrace();
                echo $trace[1]['function'], ' ', count($trace[1]['args']), "\n";
                var_dump(array_map(static fn(int $v) => $v + 1, [$n]));
            }
            return $this->base + $n;
        };
    }
}
$read = (new RowReader(11))->reader();
var_dump(array_map($read, ['3']), array_map($read->bindTo(new RowReader(50)), [1, 3]));

$last = 4;
$linked = [1, &$last];
var_dump(array_map(static function ($v) use (&$last) {
    $last += 2;
    return $v;
}, $linked), $last);
set_error_handler(static function ($level, $message) {
    echo str_contains($message, 'by reference') ? "reference warning\n" : "$message\n";
    return true;
});
var_dump(array_map(static function (&$v) { return ++$v; }, $linked), $linked);
$increment = static function (&$v) { return ++$v; };
var_dump(array_map($increment, [2]), array_map($increment, [&$last]), $last);
var_dump(array_filter([2], $increment));
restore_error_handler();

$visits = [];
try {
    array_filter($rows, static function (int $v) use (&$visits) {
        $visits[] = $v;
        if ($v === 3) {
            throw new RuntimeException('stop');
        }
        return true;
    });
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}
var_dump($visits, array_filter($rows, $odd));
try {
    array_map($twice, ['bad']);
} catch (TypeError $e) {
    echo get_class($e), ' ', $e->getTrace()[1]['function'], "\n";
}

$strings = ["a+b", "%00", "b C", "é\0", "~%ff"];
foreach ([
    static fn(string $s) => strtolower($s),
    static fn(string $s) => strtoupper($s),
    static fn(string $s) => rawurlencode($s),
    static fn(string $s) => urlencode($s),
    static fn(string $s) => rawurldecode($s),
    static fn(string $s) => urldecode($s),
] as $op) {
    for ($i = 0; $i < 120; ++$i) {
        $mapped = array_map($op, $strings);
    }
    var_dump(array_map('bin2hex', $mapped));
}
