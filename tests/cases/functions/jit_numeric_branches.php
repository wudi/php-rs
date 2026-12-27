<?php
class FloatTest {
    public float $limit = 0.0;
    public function enabled($v) {
        return ($this->limit && $v) || !$v;
    }
}
$test = new FloatTest();
foreach ([0.0, -0.0, 0.5, -1.5, 5e-324, INF, -INF] as $limit) {
    $test->limit = $limit;
    $count = 0;
    for ($i = 0; $i < 300; ++$i) {
        $count += $test->enabled($i % 2 ? $limit : 1.0);
    }
    var_dump($count);
}
$test->limit = NAN;
var_dump($test->enabled(1.0));

$counter = 0;
$update = static function ($s) use (&$counter) {
    ++$counter;
    return (int) substr($s, 1);
};
for ($i = 0; $i < 300; ++$i) {
    $update('x123');
}
foreach (['x-7', 'x 3.5e2', 'x1e500', 'xabc', 'x42px'] as $s) {
    var_dump($update($s));
}
var_dump($counter);
$counter = PHP_INT_MAX;
$update('x0');
var_dump($counter);
class IntLimit { public int $n = PHP_INT_MIN; }
function decrease(&$n) { --$n; }
$n = 500;
for ($i = 0; $i < 300; ++$i) decrease($n);
$limit = new IntLimit();
try { decrease($limit->n); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($n, $limit->n);

$left = 1;
$right = 2;
$calculate = static function ($n) use (&$left, &$right) {
    $sum = $n * 2 + $left;
    return [$sum, $sum === $right, $left !== $right, $left - $right, $right * $n];
};
function shifts($n, $bits) {
    return [$n >> $bits, $n << $bits];
}
for ($i = 0; $i < 300; ++$i) {
    $right = $i * 2 + 1;
    $last = $calculate($i);
    shifts(-$i, 3);
}
var_dump($last);
foreach ([[3, 3], [PHP_INT_MAX, PHP_INT_MIN], ['2', 2.0], [false, null]] as [$left, $right]) {
    var_dump($calculate(1));
}
foreach ([0, 1, 63, 64, 65, -1] as $bits) {
    try { var_dump(shifts(-9, $bits)); }
    catch (\ArithmeticError $e) { echo $e->getMessage(), "\n"; }
}
