<?php
class PropertyWriteTarget {
    public array $items = [0];
}

$object = new PropertyWriteTarget;
for ($i = 0; $i < 4; $i++) {
    $object->items[0] = $i;
}
var_dump($object->items);

$alias =& $object->items;
for ($i = 0; $i < 2; $i++) {
    $alias[0] = $i + 5;
}
var_dump($object->items, $alias);
