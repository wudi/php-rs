<?php
function readRows() {
    $n = 31;
    $row = [5, &$n, [7], 0];
    $key = 1;
    $copy = $row[$key];
    $n = 12;
    $nested = $row[$key + 1];
    $nested[0] = 42;
    $alias =& $n;
    $alias = $row[0];
    var_dump($copy, $n, $row[1], $row[2], $nested);
    unset($row[0]);
    foreach ([0, 1, -1, 4294967296, PHP_INT_MAX] as $key) {
        $value = $row[$key] ?? 'missing';
        var_dump($value, isset($row[$key]), empty($row[$key]));
    }
    $row[-1] = 'negative';
    $row[PHP_INT_MAX] = 'large';
    $row['name'] = 'value';
    foreach ([-1, PHP_INT_MAX, 'name'] as $key) {
        $value = $row[$key];
        var_dump($value);
    }
    $row = $row['name'];
    $row = $row[2];
    var_dump($row);
}
readRows();

class ReadTarget {
    function __destruct() {
        global $source;
        echo "drop\n";
        $source[0] += 1;
    }
}
$source = [10];
$target = new ReadTarget();
$target = $source[0];
var_dump($target, $source);
$target = $other = new ReadTarget();
$target = $source[0];
var_dump($target, $source);
unset($other);
$target = [new ReadTarget()];
$target = $source[0];
var_dump($target, $source);
$target = $other = [new ReadTarget()];
$target = $source[0];
var_dump($target, $source);
unset($other);
var_dump($source);
