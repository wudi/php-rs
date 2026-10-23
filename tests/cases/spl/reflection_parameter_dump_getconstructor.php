<?php
// ReflectionParameter's debug view is a single "name" member, isOptional()
// counts later optional/variadic parameters, and ReflectionClass exposes
// getConstructor().
$m = new ReflectionMethod('SplFileObject', 'fputcsv');
var_dump($m->getParameters());
$c = (new ReflectionClass('ArrayObject'))->getConstructor();
var_dump($c->getParameters()[0]->isOptional());
var_dump((new ReflectionClass('ArrayObject'))->getConstructor()->getName());
var_dump((new ReflectionClass('stdClass'))->getConstructor());
