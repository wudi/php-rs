<?php
// zend_closure_get_debug_info: declared-but-uninitialized statics are NULL,
// implicit arrow-function captures are absent, by-ref params carry "&".
$f = function ($a, &$b) {
    static $unset;
    static $set = 1;
    static $bound;
    return $a;
};
$outside = 1;
$arrow = fn() => $outside;
$use = function () use (&$outside) {
    static $inner;
};
var_dump($f);
var_dump($arrow);
var_dump($use);
