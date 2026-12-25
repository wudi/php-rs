<?php
class CounterCell { public int $value = 7; }
class OffsetCell {
    public int $pad = 100;
    public int $value = 11;
}
class HookCell {
    public int $value = 8 {
        get { echo "get "; return $this->value; }
        set { echo "set $value "; $this->value = $value; }
    }
}

function stepCounter($cell) {
    $a = $cell->value++;
    $b = ++$cell->value;
    $c = $cell->value--;
    $d = --$cell->value;
    return $a * 1000 + $b * 100 + $c * 10 + $d;
}

function combineCounter($cell, $n) {
    $a = $cell->value += $n + 1;
    $b = $cell->value *= $n;
    $c = $cell->value ^= $n;
    $cell->value -= $n;
    return $a + $b + $c;
}

$cell = new CounterCell;
$total = 0;
for ($i = 0; $i < 150; ++$i) {
    $cell->value = $i;
    $total += stepCounter($cell);
    $total += combineCounter($cell, 3);
}
echo "$total $cell->value\n";

$offset = new OffsetCell;
echo stepCounter($offset), " $offset->pad $offset->value\n";
echo stepCounter(new HookCell), "\n";
$alias =& $cell->value;
$alias = 17;
echo stepCounter($cell), ' ', combineCounter($cell, 4), " $alias\n";
unset($alias);
$cell->value = PHP_INT_MAX;
try {
    stepCounter($cell);
} catch (Throwable $e) {
    echo get_class($e), " $cell->value\n";
}
unset($cell->value);
try {
    stepCounter($cell);
} catch (Throwable $e) {
    echo get_class($e), "\n";
}

$decrement = static fn($c) => $c->value--;
$cell->value = 100;
for ($i = 0; $i < 100; ++$i) $last = $decrement($cell);
echo "$last $cell->value\n";
$cell->value = PHP_INT_MIN;
try {
    $decrement($cell);
} catch (Throwable $e) {
    echo get_class($e), " $cell->value\n";
}
