<?php
// getClosureUsedVariables reports only use()/arrow-fn captures (not static
// declarations), keeps by-ref captures as references, and skips undefined ones
$f = function () {
    static $one = 1;
};
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

$one = 1;
$two = 2;
$f = function () use ($one, $two) {
    static $three = 3;
};
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

$f = fn () => $three = [$one];
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

$f = function () use (&$one) {
    static $three = 3;
};
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

var_dump((new ReflectionFunction('strlen'))->getClosureUsedVariables());
