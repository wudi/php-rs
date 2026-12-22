<?php
function dynamicCapacity($v) {
    return [8 => $v, 10, 20, 30, 40, 50, 60, 70, 80];
}
function capacityByReference(&$v) {
    return [8 => &$v, 10, 20, 30, 40, 50, 60, 70, 80];
}
$v = 9;
debug_zval_dump([1 => '*'], [7 => 1], [8 => 1], [1 => 1, 3 => 2, 12 => 3]);
debug_zval_dump([0, 1, 2, 3, 8 => 4], [0, 1, 2, 3, 4, 15 => 5], [0, 1, 2, 3, 4, 16 => 5]);
debug_zval_dump([8 => 9, 10, 20, 30, 40, 50, 60, 70, 80], dynamicCapacity($v));
$refs = capacityByReference($v);
$v = 11;
var_dump($refs[8], array_keys($refs));
$tail = ['x', 'y'];
$unpacked = [1 => 'a', 7 => 'b', ...$tail];
debug_zval_dump($unpacked);
$a = [1 => 'first', 7 => 'last'];
next($a);
$a[] = 'append';
var_dump(key($a), current($a), $a);
$it = new ArrayIterator([1 => 11, 7 => 77]);
$it->next();
$it->append(88);
var_dump($it->key(), $it->current());
$it->next();
var_dump($it->key(), $it->current());
