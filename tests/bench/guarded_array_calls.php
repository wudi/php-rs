<?php
namespace Bench;

final class Fields {
    public static function accepts($row) {
        return is_array($row) || $row instanceof \ArrayAccess;
    }

    public static function contains($row, $key) {
        if ($row instanceof \ArrayAccess) return $row->offsetExists($key);
        if (is_float($key) || is_null($key)) $key = (string) $key;
        return array_key_exists($key, $row);
    }
}

function run($mode, $row, $key, $n) {
    $sum = 0;
    switch ($mode) {
        case 'object':
        case 'accept':
            for ($i = 0; $i < $n; ++$i) $sum += Fields::accepts($row);
            break;
        case 'contains':
            for ($i = 0; $i < $n; ++$i) $sum += Fields::contains($row, $key);
            break;
        case 'both':
            for ($i = 0; $i < $n; ++$i) $sum += Fields::accepts($row) && Fields::contains($row, $key);
            break;
        case 'direct':
            for ($i = 0; $i < $n; ++$i) $sum += \is_array($row) && \array_key_exists($key, $row);
            break;
        default: throw new \InvalidArgumentException($mode);
    }
    return $sum;
}
$mode = $argv[1];
$key = $argv[2];
$n = 240000;
$row = ['id' => null, 'value' => 10];
if ($mode === 'object') $row = new \ArrayObject($row);
$expect = $key === 'id' || $mode === 'accept' || $mode === 'object';
for ($i = 0; $i < 16; ++$i) run($mode, $row, $key, 64);
$start = hrtime(true);
$sum = run($mode, $row, $key, $n);
$elapsed = hrtime(true) - $start;
if ($sum !== ($expect ? $n : 0)) throw new \LogicException('unexpected count');
echo $sum, ' ', $elapsed / $n, "\n";
