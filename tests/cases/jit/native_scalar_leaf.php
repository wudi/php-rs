<?php

function scalar_leaf_total(int $value) {
    $saved = $value & 7;
    $value += 9;
    return $value + $saved;
}

function scalar_leaf_select(bool $choose, int $value): int {
    if ($choose) {
        return $value ^ 7;
    }
    return $value - 3;
}

function scalar_leaf_compare(int $left, int $right): bool {
    return $left < $right;
}

$total = 'scalar_leaf_total';
$select = 'scalar_leaf_select';
$compare = 'scalar_leaf_compare';
for ($i = 0; $i < 280; ++$i) {
    $total($i);
    $select(true, $i);
    $compare($i, 10);
}

$value = 20;
$alias =& $value;
var_dump($total($alias), $value);
var_dump($select(true, 20), $select(false, 20));
var_dump($compare(3, 10), $compare(20, 10));
var_dump($total(PHP_INT_MAX));
var_dump($total(20));

$reflect = new ReflectionFunction($total);
var_dump($reflect->invoke(20), $reflect->invoke(PHP_INT_MAX));
try {
    $total([]);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

class ScalarLeafReceiver {
    public function read(int $value): int {
        return $value ^ 11;
    }

    public function __destruct() {
        echo "retired\n";
    }
}

$receiver = new ScalarLeafReceiver();
$method = 'read';
for ($i = 0; $i < 24; ++$i) {
    $receiver->$method($i);
}
var_dump($receiver->$method(3));
var_dump((new ScalarLeafReceiver())->$method(3));
unset($receiver);
