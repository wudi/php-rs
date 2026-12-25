<?php
// Reuse the same local by reference and by value at one call site.
function step(&$x, $copy) { return $x = $copy + 1; }
function readValue($x) { return $x + 1; }
class Counter {
    public static function advance(&$x, $copy) { return $x = $copy + 1; }
    public function update(&$x, $copy) { return $x = $copy + 1; }
}
$n = 180000;
$counter = new Counter;
$x = 0;
$alias =& $x;
$sum = 0;
$start = hrtime(true);
switch ($argv[1]) {
    case 'function':
        for ($i = 0; $i < $n; ++$i) $sum += step($x, $x);
        break;
    case 'static':
        for ($i = 0; $i < $n; ++$i) $sum += Counter::advance($x, $x);
        break;
    case 'method':
        for ($i = 0; $i < $n; ++$i) $sum += $counter->update($x, $x);
        break;
    case 'value':
        for ($i = 0; $i < $n; ++$i) $sum += $x = readValue($x);
        break;
    case 'plain':
        for ($i = 0; $i < $n; ++$i) $sum += $x = readValue($i);
        break;
    case 'fresh':
        for ($i = 0; $i < $n; ++$i) {
            unset($v);
            $v = $i;
            $sum += $x = step($v, $v);
        }
        break;
}
$elapsed = hrtime(true) - $start;
if ($alias !== $n || $sum !== ($n * ($n + 1)) / 2) {
    throw new LogicException('Bad alias or result');
}
echo $sum, ' ', $elapsed / $n, "\n";
