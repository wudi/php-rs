<?php
$a = new ArrayObject(['x' => 'one']);
$copy = $a->getArrayCopy();
$serialized = $a->__serialize();
$a['x'] = 'two';
$a[] = 'three';
var_dump($copy, $serialized[1], $a->getArrayCopy());
$old = $a->exchangeArray($serialized[1]);
$a['x'] = 'four';
var_dump($old, $serialized[1], $a->getArrayCopy());
