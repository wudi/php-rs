<?php
$a = [0];
for ($i = 0; $i < 4; $i++) {
    $a[0] = $i;
}
var_dump($a);

$shared = [0];
$copy = $shared;
for ($i = 0; $i < 2; $i++) {
    $shared[0] = $i + 3;
}
var_dump($shared, $copy);

$value = 7;
$referenced = [0];
$referenced[0] =& $value;
for ($i = 0; $i < 2; $i++) {
    $referenced[0] = $i;
}
var_dump($referenced, $value);

$container = [0];
$alias =& $container;
for ($i = 0; $i < 2; $i++) {
    $alias[0] = $i + 9;
}
var_dump($container, $alias);

$other = [0];
for ($i = 0; $i < 2; $i++) {
    $other[1] = $i;
    $other['0'] = $i + 5;
}
var_dump($other);
