<?php
class PackedWriteTarget {
    public array $items = [1, 2];
}

$array = [1, 2];
$alias =& $array;
$copy = $alias;
$key = 1;
$alias[$key] = 3;
$alias[$key] = 4;
var_dump($copy, $array);

$object = new PackedWriteTarget();
$copy = $object->items;
$object->items[0] = 5;
$object->items[0] = 6;
$element =& $object->items[1];
$object->items[1] = 7;
var_dump($copy, $object->items, $element);

unset($object->items[0]);
$object->items[0] = 8;
$object->items[-1] = 9;
var_dump($object->items, $object->items[1] = 10, $element);
