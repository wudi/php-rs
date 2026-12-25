<?php
namespace Bench;

final class Keys {
    public static function accepts($row) {
        return is_array($row) || $row instanceof \ArrayAccess;
    }
    public static function contains($row, $key) {
        if ($row instanceof \ArrayAccess) return $row->offsetExists($key);
        return array_key_exists($key, $row);
    }
}

function scan($mode, $row, $key, $n) {
    $sum = 0;
    switch ($mode) {
        case 'wrapped':
            for ($i = 0; $i < $n; ++$i) {
                if (Keys::accepts($row) && Keys::contains($row, $key)) $sum += $row[$key];
            }
            break;
        case 'direct':
            for ($i = 0; $i < $n; ++$i) {
                if (\array_key_exists($key, $row)) $sum += $row[$key];
            }
            break;
        case 'chain':
            for ($i = 0; $i < $n; ++$i) {
                if (\is_array($row) && \array_key_exists($key, $row)) $sum += $row[$key];
            }
            break;
        case 'isset':
            for ($i = 0; $i < $n; ++$i) {
                if (isset($row[$key])) $sum += $row[$key];
            }
            break;
        case 'literal':
            for ($i = 0; $i < $n; ++$i) {
                if (\array_key_exists('id', $row)) $sum += $row['id'];
            }
            break;
        case 'different':
            for ($i = 0; $i < $n; ++$i) {
                if (\array_key_exists($key, $row)) $sum += $row['other'];
            }
            break;
        default: throw new \InvalidArgumentException($mode);
    }
    return $sum;
}

$mode = $argv[1];
$row = ['other' => 7];
if ($argv[2] === 'id') $row['id'] = 3;
$key = 'id';
$n = 240000;
for ($i = 0; $i < 16; ++$i) scan($mode, $row, $key, 64);
$start = hrtime(true);
$sum = scan($mode, $row, $key, $n);
$elapsed = hrtime(true) - $start;
$expect = $argv[2] === 'id' ? $n * ($mode === 'different' ? 7 : 3) : 0;
if ($sum !== $expect) throw new \LogicException('guarded read');
echo $sum, ' ', $elapsed / $n, "\n";
