<?php
declare(strict_types=1);

trait Accumulate {
    public static function add(int $n, int &$sum = 3): int {
        $sum += $n;
        if ($n < 0) throw new Exception(static::class . ":" . $sum);
        return $sum;
    }
}
class CounterBase {
    use Accumulate;
    public static function forward(int $n): int { return self::add($n + 1); }
    public function collect(string $text, ?array &$out = null): int {
        return preg_match('/(b+)/', $text, $out);
    }
}
class CounterChild extends CounterBase {}
class CounterOther { use Accumulate; }
class_alias(CounterOther::class, 'OtherAlias');

function countValue(int $n, int &$x = 2): int {
    return $x += $n;
}
function visit($callable, $n) { return $callable($n); }
$inc = static function (int $n, int &$x = 7): int { return $x += $n; };
$counter = new CounterChild;
$total = 0;
for ($i = 0; $i < 150; ++$i) {
    $total += CounterBase::add($i) + CounterBase::add($i + 1);
    $total += CounterChild::forward($i) + OtherAlias::add($i + 2);
    $total += countValue($i) + $counter->collect('abb');
    $total += visit($inc, $i) + visit('countValue', $i);
}
var_dump($total);
$x = 8;
$alias =& $x;
var_dump(CounterBase::add($x, $alias), countValue($x, $x), $inc(1, $x), $alias);
var_dump($counter->collect('abb', $m), $m, $counter->collect('c', $m), $m);
var_dump(CounterChild::add(sum: $alias, n: 3), countValue(...[1, &$alias]), $x);
foreach ([CounterBase::class, CounterChild::class, 'OtherAlias'] as $name) {
    try { $name::add(-1, $x); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
}
try { CounterChild::forward(-2); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
try { CounterBase::add("2"); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($x, CounterBase::add(1), countValue(1), $inc(1));
