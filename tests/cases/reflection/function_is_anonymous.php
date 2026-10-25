<?php
// ReflectionFunction::isAnonymous / isDisabled, and getFunction() after the
// generator terminated.
$rf = new ReflectionFunction(function () {});
var_dump($rf->isAnonymous());
$rf = new ReflectionFunction('strlen');
var_dump($rf->isAnonymous());
$rf = new ReflectionFunction(strlen(...));
var_dump($rf->isAnonymous());

function gen()
{
    yield 1;
}
$g = gen();
$ref = new ReflectionGenerator($g);
echo "before: ", $ref->getFunction()->getName(), "\n";
foreach ($g as $v) {
}
echo "after: ", $ref->getFunction()->getName(), "\n";
