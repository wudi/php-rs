<?php
// ReflectionClass::getMethod('__invoke') on the bare Closure class builds a
// throwaway Closure first, so the ReflectionMethod takes the next handle
$closure = function ($a) { echo $a; };

$r = new ReflectionClass('closure');
var_dump($r->getMethod('__invoke')->getName());
var_dump($r->getMethod('__invoke')->getDeclaringClass()->getName());

$r = new ReflectionClass($closure);
var_dump($r->getMethod('__invoke')->getName());
var_dump($r->getMethod('__invoke')->getNumberOfParameters());

$r = new ReflectionObject($closure);
var_dump($r->getMethod('__invoke')->getName());
