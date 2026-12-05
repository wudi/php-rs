<?php
$original = (object) ['child' => new stdClass];
$copy = clone $original;
$property = (new ReflectionObject($original))->getProperty('child');
$property->setValue($copy, clone $property->getValue($copy));
var_dump($copy->child !== $original->child, $copy == $original);
