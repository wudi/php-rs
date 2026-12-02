<?php
class BorrowedIntegerProperty {
    public $value = 12;

    public function compare($other) {
        return $this->value <=> $other;
    }
}

class BorrowedIntegerGetter {
    public function __get($name) {
        echo "get $name\n";
        return 12;
    }
}

function addProperty($object, $other) {
    return $other + $object->value;
}

function subtractProperty($object, $other) {
    return $object->value - $other;
}

function compareProperty($object, $other) {
    if ($other < $object->value) {
        return $object->value & $other;
    }
    return $other === $object->value;
}

function multiplyProperties($object) {
    return $object->value * $object->value;
}

function sumProperty($object, $values) {
    $sum = 0;
    foreach ($values as $value) {
        $object->value = $value;
        $sum += $object->value;
    }
    return $sum;
}

$box = new BorrowedIntegerProperty;
foreach ([5, 12, 15, 3] as $other) {
    var_dump(addProperty($box, $other), subtractProperty($box, $other),
        compareProperty($box, $other), multiplyProperties($box), $box->compare($other));
}
var_dump(sumProperty($box, [1, 2, 4, 1.5, 3, '7', 8]));

$box->value = PHP_INT_MAX;
var_dump(addProperty($box, 1), multiplyProperties($box));
$box->value = PHP_INT_MIN;
var_dump(subtractProperty($box, 1));

$alias =& $box->value;
$alias = 9;
var_dump(addProperty($box, 3), compareProperty($box, 9));
$alias = '9';
var_dump(addProperty($box, 3), compareProperty($box, 9));
$alias = 2.5;
var_dump(addProperty($box, 3), $box->compare(3));
$alias = ['property' => 'value'];
var_dump(addProperty($box, ['left' => 'value']));

$getter = new BorrowedIntegerGetter;
var_dump(addProperty($getter, 2), subtractProperty($getter, 2), multiplyProperties($getter));
