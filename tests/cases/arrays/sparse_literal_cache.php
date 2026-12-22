<?php
function sparseLiteral() {
    return [1 => 'a', 3 => 'b', 6 => 'c', 7 => 'd'];
}
function inspectSparse($a = [0 => 11, 2 => 14, 5 => 17]) {
    $copy = $a;
    var_dump(count($a), array_is_list($a), array_keys($a), key($a), current($a));
    var_dump(next($a), key($a), end($a), key($a), reset($a), key($a));
    foreach ($a as $k => $v) echo "$k=$v ";
    echo "\n";
    $a[] = 'next';
    $a[1] = 'edit';
    unset($a[3]);
    $a[3] = 'back';
    var_dump($a, $copy, [...$copy], $copy + [1 => '*']);
}
class SparseDefaults {
    const VALUES = [1 => '*'];
    public array $items = [2 => [1 => 'a'], 4 => [0 => 'b', 2 => 'c']];
}
for ($i = 0; $i < 2; ++$i) {
    inspectSparse();
    inspectSparse(sparseLiteral());
    $obj = new SparseDefaults();
    $obj->items[2][] = $i;
    var_dump($obj->items, (new SparseDefaults())->items, ['file'] + SparseDefaults::VALUES);
    $a = sparseLiteral();
    $alias = $a;
    foreach ($a as &$v) $v .= '!';
    unset($v);
    var_dump($a, $alias, sparseLiteral());
}
