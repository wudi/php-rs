<?php
// A single positional value can reach RETURN unchanged. Keep widening,
// weak coercion, by-reference sends and real body work as controls.
final class ForwardTest {
    public static function pass(int $v): int { return $v; }
}
function passNumber(int $v): int { return $v; }
function passFloat(int $v): float { return $v; }
function passReference(&$v) { return $v; }
function plusOne($v) { return $v + 1; }
$n = 180000;
$total = 0;
$v = 7;
$text = '7';
$start = hrtime(true);
switch ($argv[1]) {
    case 'static':
        for ($i = 0; $i < $n; ++$i) $total += ForwardTest::pass($v);
        break;
    case 'exact':
        for ($i = 0; $i < $n; ++$i) $total += passNumber($v);
        break;
    case 'weak':
        for ($i = 0; $i < $n; ++$i) $total += passNumber($text);
        break;
    case 'widen':
        for ($i = 0; $i < $n; ++$i) $total += passFloat($v);
        break;
    case 'reference':
        for ($i = 0; $i < $n; ++$i) $total += passReference($v);
        break;
    case 'body':
        for ($i = 0; $i < $n; ++$i) $total += plusOne($v);
        break;
    default:
        throw new InvalidArgumentException($argv[1]);
}
$ns = hrtime(true) - $start;
$expected = $n * match ($argv[1]) { 'widen' => 7.0, 'body' => 8, default => 7 };
if ($total !== $expected) throw new LogicException('bad type or total');
echo gettype($total), '-', $total, ' ', $ns / $n, "\n";
