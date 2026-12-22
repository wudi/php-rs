<?php
// Warm the same call sites across different representations. The caller
// chooses receive strictness and the function body chooses return strictness.
function nullableInt(?int $n): ?int { return $n; }
function numericResult($n): int { return $n; }
function widened(float $n): int|float { return $n; }
function preserveNumber(int|float $n): int|float { return $n; }
function bothChecks(int $n): float { return $n; }
function narrowAgain(float $n): int { return $n; }
function acceptsCallable(int|callable $n) { return $n; }
final class NumberGate {
    public static function receive(float $x) { return $x; }
    public static function result($x): int { return $x; }
}
eval(<<<'CODE'
declare(strict_types=1);
function strictReceive(int $n): int { return $n; }
function strictResult($n): int { return $n; }
function strictCalls($s) {
    try { var_dump(nullableInt($s)); } catch (TypeError) { echo "strict input\n"; }
    var_dump(numericResult($s));
}
CODE);
foreach (['7', " \t-0009\n", (string) PHP_INT_MIN, (string) PHP_INT_MAX] as $s) {
    var_dump(nullableInt($s), numericResult($s), NumberGate::result($s), strictReceive($s));
    try { var_dump(strictResult($s)); } catch (TypeError) { echo "strict result\n"; }
    strictCalls($s);
    var_dump(bothChecks($s));
}
foreach ([0, -1, 9007199254740993, PHP_INT_MIN, PHP_INT_MAX] as $i) {
    var_dump(widened($i), preserveNumber($i), NumberGate::receive($i));
    try { var_dump(narrowAgain($i)); } catch (TypeError) { echo "narrow\n"; }
}
var_dump(nullableInt(null), acceptsCallable('strlen'), acceptsCallable('11'));
foreach (['1e1', '7.0', '-0.0', ' +00012.000 ', '7junk', '9223372036854775808',
          '9223372036854775807.0', '-9223372036854775808.0', '1e999', "9\0", '42'] as $s) {
    try { var_dump(nullableInt($s)); } catch (TypeError) { echo "input error\n"; }
    try { var_dump(numericResult($s)); } catch (TypeError) { echo "result error\n"; }
}
