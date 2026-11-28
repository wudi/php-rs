<?php
function shared_counter() {
    static $n = 0;
    return ++$n;
}

$first = shared_counter(...);
$second = shared_counter(...);
var_dump($first(), $second(), shared_counter());
$shared_clone = clone $first;
var_dump($shared_clone(), $second());

$seed = 100;
$real = static function () use ($seed) {
    static $n = 0;
    return $seed + ++$n;
};
var_dump($real());
$clone = clone $real;
$bound = $real->bindTo(null);
var_dump($real(), $real(), $clone(), $bound(), $clone(), $bound());

$alias = 10;
$reader = static function () use (&$alias) { return ++$alias; };
$copy = clone $reader;
var_dump($reader(), $copy(), $alias);
