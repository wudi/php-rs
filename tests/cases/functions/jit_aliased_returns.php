<?php
// A value return must copy the current referent and preserve outside aliases.
function aliasedArray(&$source): array {
    $local =& $source;
    return $local;
}
function capturedArray($value): array {
    $items = [$value];
    $keep = static function () use (&$items) { return $items; };
    return $items;
}
function aliasedInt(&$source): int { return $source; }
function aliasedObject(&$source): ?ArrayObject { return $source; }

$input = [1];
$number = 42;
$object = new ArrayObject;
for ($i = 0; $i < 180; ++$i) {
    $copy = aliasedArray($input);
    $items = capturedArray($i);
    $integer = aliasedInt($number);
    $same = aliasedObject($object);
}
$copy[] = 2;
$input[] = 3;
var_dump($copy, $input, $items, $integer, $same === $object);
$number = '33';
var_dump(aliasedInt($number), $number);
$object = null;
var_dump(aliasedObject($object));
$object = new stdClass;
try {
    aliasedObject($object);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$input = false;
try {
    aliasedArray($input);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
