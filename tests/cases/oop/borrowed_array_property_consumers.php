<?php
class BorrowedArrayBox {
    public $items = ['present' => null, 1 => 'one', '01' => 0, '' => 'empty key'];
}

class BorrowedArrayHook {
    public array $items {
        get {
            echo "hook\n";
            return ['present' => null];
        }
    }
}

class BorrowedArrayMagic {
    public function __isset($name) { echo "isset $name\n"; return true; }
    public function __get($name) { echo "get $name\n"; return ['present' => 1]; }
}

function propertyHasKey($object, $key): bool {
    if (array_key_exists($key, $object->items)) {
        return true;
    }
    return false;
}

function propertyArrayCount($object): int {
    return count($object->items);
}

function propertyKeyIsset($object, $key): bool {
    return isset($object->items[$key]);
}

function propertyKeyEmpty($object, $key): bool {
    return empty($object->items[$key]);
}

function checkPropertyArray($object, $key) {
    var_dump(
        propertyHasKey($object, $key),
        propertyArrayCount($object),
        propertyKeyIsset($object, $key),
        propertyKeyEmpty($object, $key),
    );
}

$box = new BorrowedArrayBox;
foreach (['present', 'present', 'missing', '1', 1, '01', true] as $key) {
    checkPropertyArray($box, $key);
}

set_error_handler(function ($level, $message) use ($box) {
    echo $message, "\n";
    $box->items = ['replacement' => 1];
    return true;
});
var_dump(propertyHasKey($box, null), propertyHasKey($box, 'replacement'));
restore_error_handler();

$alias =& $box->items;
$alias = ['present' => false];
checkPropertyArray($box, 'present');
$alias = new ArrayObject(['present' => 1]);
var_dump(propertyArrayCount($box), propertyKeyIsset($box, 'present'), propertyKeyEmpty($box, 'present'));
try {
    propertyHasKey($box, 'present');
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}

foreach ([new BorrowedArrayHook, new BorrowedArrayMagic] as $other) {
    checkPropertyArray($other, 'present');
}
