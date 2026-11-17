<?php
// FETCH_DIM_R on a string yields a one-byte string. An out-of-range offset
// deopts so the interpreter prints its warning and returns ""; a bool key
// prints a "String offset cast" warning and stays in the interpreter too.
function at($n) {
    $s = "abcdef";
    return $s[$n];
}
function chars($n) {
    $s = "abcdef";
    $t = "";
    for ($i = 0; $i < $n; $i++) { $t .= $s[$i % 6]; }
    return $t;
}
function strlen_at($n) {
    $s = "abcdef";
    return strlen($s[$n]) + $n;
}
function bool_key($n) {
    $s = "xy";
    return $s[true];
}
function negative($n) {
    $s = "abc";
    return $s[-1];
}
function too_big($n) {
    $s = "abc";
    return $s[9];
}
var_dump(at(2), chars(8), strlen_at(3), bool_key(1));
var_dump(negative(1), too_big(1));
