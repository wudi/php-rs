<?php
class NativeSlotStorage {
    public $first = 'initial';
    public $second = 'second';
}
$storage = new NativeSlotStorage;
$array = new ArrayObject($storage);
$value = 'one';
$array['first'] =& $value;
$value = 'two';
var_dump($storage->first, $array['first']);
$other = 'three';
$array['second'] =& $other;
$other = 'four';
var_dump($storage->second, $array['second']);
unset($storage->first);
$array['first'] =& $value;
$value = 'five';
var_dump($storage->first, $array->getArrayCopy());
$nested = new ArrayObject($array);
$nested['first'] =& $other;
$other = 'six';
var_dump($storage->first, $array['first'], $nested['first'], $value);
