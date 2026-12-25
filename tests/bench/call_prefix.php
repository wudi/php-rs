<?php
// Keep a pending call live while the last argument is computed.
namespace CallPrefix;

function combine($a, $b, $c) { return $a + $b + $c; }

class Row {
    public $value = 3;
    public $data = [5];
    public function add($a, $b, $c) { return $a + $b + $c; }
    public static function sum($a, $b, $c) { return $a + $b + $c; }
}

function run($mode, $n, $row, $items, $fn) {
    $total = 0;
    $a = 3;
    $b = 5;
    switch ($mode) {
        case 'function':
            for ($i = 0; $i < $n; ++$i) $total += combine($a, $b, $i & 3);
            break;
        case 'method':
            for ($i = 0; $i < $n; ++$i) $total += $row->add($a, $b, $i & 3);
            break;
        case 'static':
            for ($i = 0; $i < $n; ++$i) $total += Row::sum($a, $b, $i & 3);
            break;
        case 'dynamic':
            for ($i = 0; $i < $n; ++$i) $total += $fn($a, $b, $i & 3);
            break;
        case 'path':
            for ($i = 0; $i < $n; ++$i) $total += combine($row->value, $row->data[0], $i & 3);
            break;
        case 'offset':
            for ($i = 0; $i < $n; ++$i) $total += combine($items[0], $b, $i & 3);
            break;
        case 'control':
            for ($i = 0; $i < $n; ++$i) {
                $c = $i & 3;
                $total += combine($a, $b, $c);
            }
            break;
    }
    return $total;
}

$n = 120000;
$row = new Row;
$fn = __NAMESPACE__ . '\\combine';
// The method JIT counts entries. A single long loop can stay in the VM.
for ($warm = 0; $warm < 100; ++$warm) run($argv[1], 4, $row, [3], $fn);
$start = hrtime(true);
$sum = run($argv[1], $n, $row, [3], $fn);
$elapsed = hrtime(true) - $start;
if ($sum !== 38 * intdiv($n, 4)) throw new \LogicException('Bad argument result');
echo $sum, ' ', $elapsed / $n, "\n";
