<?php
function split_path($value, $carry) {
    $local = $carry + 1;
    if ($value <= 10) {
        return $local + $value;
    }
    return $local * $value;
}

for ($i = 0; $i < 24; $i++) {
    $answer = split_path($i, 2);
    if ($i === 3 || $i === 15) {
        var_dump($answer);
    }
}
var_dump(split_path(PHP_INT_MAX, 2));
var_dump(split_path(PHP_INT_MIN, -2));
var_dump(split_path(4, 8));
