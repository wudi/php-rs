<?php
// Zend's fast_equal_check short-circuits on identical HashTable pointers, so a
// self-referencing array equals itself without recursing.
$arr = [1];
$arr[1] = &$arr;
var_dump($arr[1] === $arr);
var_dump($arr[1] == $arr);
var_dump($arr === $arr);
var_dump($arr == $arr);

// a copy is a different HashTable: no short-circuit, guarded recursion
$copy = $arr;
var_dump($copy === $arr);
var_dump($copy[1] === $arr);

// nested but distinct
$a = [1];
$b = [1];
$b[1] = &$b;
$a[1] = &$a;
var_dump($a === $b);
