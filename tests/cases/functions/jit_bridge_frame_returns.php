<?php
declare(strict_types=1);

class CounterRow {
    public int $value = 0;

    function set(int $value): static {
        $this->value = $value;
        return $this;
    }

    function sum($left, $right) {
        static $calls = 0;
        ++$calls;
        if ($left < 0) throw new RangeException("negative at $calls");
        return $left + $right;
    }

    function record(array $pair, int $step = 1) {
        static $calls = 0;
        ++$calls;
        return [$calls, $this->sum($pair[0], $step), $pair[1]];
    }
}

function project(CounterRow $row, $items, $offset) {
    $out = ['two' => null];
    $copy = $out;
    foreach ($items as $key => $item) {
        $row->set($item);
        $out[$key] = $row->record([$row->sum($row->value, $offset), $key]);
    }
    $out[] = $row->value;
    return [$copy, $out];
}

$row = new CounterRow;
$n = 4;
$items = [1, 'two' => &$n, '02' => 7, 5 => 9];
unset($items[0]);
for ($i = 0; $i < 180; ++$i) {
    $array = project($row, $items, $i);
    $iterator = project($row, new ArrayIterator($items), $i);
}
$n = 8;
var_dump($array, $iterator, $row->value);
$alias =& $row->value;
foreach ([[[3, '4'], 1], [[2, -1], 1], [[2], -3], [[2, 5], 1]] as [$input, $offset]) {
    try {
        var_dump(project($row, $input, $offset));
    } catch (TypeError $e) {
        echo $e::class, "\n";
    } catch (RangeException $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($alias);
}
