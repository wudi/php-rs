<?php
function writeMixed() {
    $x = 1;
    $row = ['before' => true, -1 => 3, 0 => 4, '00' => 5, PHP_INT_MAX => 6,
        PHP_INT_MIN => 7, -3 => &$x, 20 => null];
    foreach ([-1, 0, '-1', '0', '00', PHP_INT_MAX, PHP_INT_MIN, -3, 20] as $i => $key) {
        $row[$key] = $i + 30;
        var_dump($row[$key]);
    }
    var_dump($row, $x);
    $copy = $row;
    $row[-1] = false;
    $row[0] = 5.5;
    $alias =& $row;
    $alias[-1] = null;
    $alias[0] = 9;
    unset($row[-1]);
    $row[-1] = 22;
    var_dump($row, $copy);
    $packed = [10, 20, 30];
    $packed[-2] = 33;
    $packed[-2] = 34;
    $packed[0] = 40;
    $packed[] = 5;
    var_dump($packed);
}
writeMixed();
class TypedCell { public int $n = 8; }
$c = new TypedCell;
$typed = ['mixed' => true, -1 => &$c->n];
try {
    $typed[-1] = null;
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($typed, $c->n);
