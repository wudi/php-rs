<?php
final class FinalScalarLeaf {
    public function length(string $value): int {
        return strlen($value);
    }

    public function count(array $value): int {
        return count($value);
    }

    public function isString($value): bool {
        return is_string($value);
    }

    public function identity($value) {
        return $value;
    }
}

$object = new FinalScalarLeaf();
var_dump($object->length('hello'));
var_dump($object->count([1, 2, 3]));
var_dump($object->isString('x'), $object->isString(1));
var_dump($object->identity(42));
