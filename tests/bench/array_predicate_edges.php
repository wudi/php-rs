<?php
// Compare wrappers and direct predicates on the same array and live key.
final class ArrayGate {
    public static function accepts($a): bool { return is_array($a) || $a instanceof ArrayAccess; }
    public static function contains($a, $k) { return array_key_exists($k, $a); }
}
function acceptsRow($a) { return is_array($a) || $a instanceof ArrayAccess; }
function containsKey(array $a, $k): bool { return array_key_exists($k, $a); }

$row = ['id' => 1, 'key' => null];
$key = $argv[2] ?? 'key';
$n = 180000;
$sum = 0;
$start = hrtime(true);
switch ($argv[1]) {
    case 'static':
        for ($i = 0; $i < $n; ++$i) $sum += ArrayGate::accepts($row) && ArrayGate::contains($row, $key);
        break;
    case 'function':
        for ($i = 0; $i < $n; ++$i) $sum += acceptsRow($row) && containsKey($row, $key);
        break;
    case 'direct':
        for ($i = 0; $i < $n; ++$i) $sum += is_array($row) && array_key_exists($key, $row);
        break;
    default:
        throw new InvalidArgumentException($argv[1]);
}
$ns = hrtime(true) - $start;
if ($sum !== ($key === 'key' ? $n : 0)) throw new LogicException("unexpected count");
echo $sum, ' ', $ns / $n, "\n";
