<?php
// A one-bucket hash may need renumbering or may overwrite a string key.
foreach ([
    [['a'], ['b']],
    [[-1 => 'a'], [8 => 'b']],
    [['01' => 'a'], ['01' => 'b']],
    [['x' => 'a'], ['b']],
    [[2 => 'a'], [0 => 'b']],
] as [$left, $right]) {
    $merged = array_merge($left, $right);
    $merged[] = 'tail';
    var_dump($merged);
}

$shared = 'first';
$lone = 'second';
$left = [&$shared];
$right = [&$lone];
unset($lone);
$merged = array_merge($left, $right, $left);
$merged[0] = 'shared';
$merged[1] = 'separate';
var_dump($shared, $left, $right, $merged, ReflectionReference::fromArrayElement($merged, 1));

$holes = ['removed' => 1, -4 => 2];
unset($holes['removed']);
var_dump(array_merge([0], $holes, ['tail']));
