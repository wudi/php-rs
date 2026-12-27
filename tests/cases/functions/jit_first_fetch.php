<?php
function collectRows($rows, $yield = false) {
    static $entries = 0;
    ++$entries;
    $out = [];
    foreach ($rows as $key => $value) {
        if ($yield) Fiber::suspend($key);
        $out[$key] = $value;
    }
    return $out;
}
class Rows implements IteratorAggregate {
    public function getIterator(): Traversable {
        echo "open\n";
        return new ArrayIterator(['first' => 1, 'last' => 2]);
    }
}
$n = 42;
$rows = [0, 'k' => &$n, 3 => 7];
unset($rows[0]);
for ($i = 0; $i < 160; ++$i) {
    $copy = collectRows($rows);
    $spl = collectRows(new ArrayIterator($rows));
}
$n = 99;
var_dump($copy, $spl, collectRows([]), collectRows(new ArrayIterator([])));
var_dump(collectRows(new Rows()));
$fiber = new Fiber(fn() => collectRows($rows, true));
var_dump($fiber->start(), $fiber->resume(), $fiber->resume(), $fiber->getReturn());
