<?php
// A by-reference foreach cursor follows the *array variable*: a plain copy or
// an element unset mid-loop keeps its position in the same table, while
// array_splice swaps the table out and the cursor re-seeds from the new
// table's internal pointer (zend_hash_iterator_pos_ex, php_splice).
$a = [1 => 1, 3 => 3];
foreach ($a as $k => &$v) {
    echo "a:$k\n";
    $a[0] = 0;
    unset($a[0]);
}
unset($v);

$b = [1, 2, 3];
foreach ($b as $k => &$v) {
    echo "b:$k=$v\n";
    $copy = $b;
}
unset($v);

$c = [1];
$i = 0;
foreach ($c as &$v) {
    echo "c:$v\n";
    $c = array_splice($c, 0);
    if (++$i == 2) {
        break;
    }
}
unset($v);

$d = [1, 2, 3, 4];
$i = 0;
foreach ($d as &$v) {
    echo "d:$v\n";
    if ($i++ == 0) {
        $d = array_splice($d, 1);
    }
}
unset($v);

$e = [1, 2, 3, 4, 5, 0];
foreach ($e as &$v) {
    echo "e:$v\n";
    if ($v == 3) {
        rsort($e);
    }
}
