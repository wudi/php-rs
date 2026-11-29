<?php

$previousLimit = ini_set('memory_limit', '2M');
var_dump(count(array_fill(0, 900, null)));
ini_set('memory_limit', $previousLimit);

$baseline = memory_get_usage(true);
$values = array_fill(50, 131022, 'original');
$filled = memory_get_usage(true) - $baseline;
var_dump($filled, count($values), array_key_first($values), array_key_last($values));

$copy = $values;
$copy[50] = 'changed';
var_dump(memory_get_usage(true) - $baseline, $values[50], $copy[50]);
unset($copy);
var_dump(memory_get_usage(true) - $baseline === $filled);

$values[] = 'appended';
var_dump(memory_get_usage(true) - $baseline, array_key_last($values), $values[131072]);
unset($values);
var_dump(memory_get_usage(true) === $baseline);
