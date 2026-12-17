<?php
// Time the same receive/return pair with distinct input and output types.
// A fraction and a second conversion must use ordinary call verification.
function wideReceive(float $v) { return $v; }
function wideUnion(float $v): float|int { return $v; }
function keepUnion(float|int $v): float|int { return $v; }
function weakResult($v): int { return $v; }
function weakReceive(?int $v): ?int { return $v; }
function twoChecks(int $v): float { return $v; }
final class ConvertStatic {
    public static function receive(float $v): float { return $v; }
    public static function result($v): int { return $v; }
}
$n = 180000;
$v = 7;
$text = " \t+007\n";
$decimal = "7.0";
$total = 0;
$start = hrtime(true);
switch ($argv[1]) {
    case 'receive':
        for ($i = 0; $i < $n; ++$i) $total += wideReceive($v);
        break;
    case 'union':
        for ($i = 0; $i < $n; ++$i) $total += wideUnion($v);
        break;
    case 'preserve':
        for ($i = 0; $i < $n; ++$i) $total += keepUnion($v);
        break;
    case 'weakReturn':
        for ($i = 0; $i < $n; ++$i) $total += weakResult($text);
        break;
    case 'nullable':
        for ($i = 0; $i < $n; ++$i) $total += weakReceive($text);
        break;
    case 'decimal':
        for ($i = 0; $i < $n; ++$i) $total += weakReceive($decimal);
        break;
    case 'two':
        for ($i = 0; $i < $n; ++$i) $total += twoChecks($text);
        break;
    case 'staticReceive':
        for ($i = 0; $i < $n; ++$i) $total += ConvertStatic::receive($v);
        break;
    case 'staticReturn':
        for ($i = 0; $i < $n; ++$i) $total += ConvertStatic::result($text);
        break;
    default:
        throw new InvalidArgumentException('unknown case');
}
$elapsed = hrtime(true) - $start;
$expected = match ($argv[1]) {
    'receive', 'union', 'two', 'staticReceive' => $n * 7.0,
    default => $n * 7,
};
if ($total !== $expected) throw new LogicException('wrong value or type');
echo gettype($total), '-', $total, ' ', $elapsed / $n, "\n";
