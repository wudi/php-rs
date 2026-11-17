<?php
// A local array whose elements are all strings: the slot holds the array
// pointer, an element read yields a string pointer, and a write stores the
// value's own string. An element read as a call argument goes through a
// PATH_BEGIN/PATH_DIM chain in the op array; the compiled body reads it like
// FETCH_DIM_R and passes the value.

function first() {
    $a = ["x"];
    return $a[0];
}
function nth($n) {
    $a = ["aa", "bbb", "c"];
    return $a[$n % 3];
}
function slen_arg($n) {
    $a = ["aa", "bbb", "c"];
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t += strlen($a[$i % 3]); }
    return $t;
}
function slen_tmp($n) {
    $a = ["one", "three"];
    $t = 0;
    for ($i = 0; $i < $n; $i++) {
        $v = $a[$i % 2];
        $t += strlen($v);
    }
    return $t;
}
function write_then_read() {
    $a = ["x"];
    $a[0] = "hello";
    return strlen($a[0]);
}
function append_elem($n) {
    $a = ["a", "b"];
    $a[] = $n > 0 ? "c" : "d";
    return $a[0] . $a[1] . $a[2];
}
function concat_all($n) {
    $a = ["one", "two", "three"];
    $s = "";
    for ($i = 0; $i < $n; $i++) { $s .= $a[$i % 3]; }
    return $s;
}
function foreach_join() {
    $a = ["one", "two", "three"];
    $s = "";
    foreach ($a as $v) { $s .= $v; }
    return $s;
}
function foreach_grow() {
    $a = ["one", "two"];
    $s = "";
    foreach ($a as $v) { $v .= "!"; $s .= $v; }
    return $s . $a[0];
}
// a string read out of an array is shared with the element, not copied, so a
// later append must leave the element alone
function elem_into_slot() {
    $a = ["aa", "bb"];
    $v = $a[0];
    $v .= "!";
    return $v . "|" . $a[0];
}
function elem_shared() {
    $a = ["one", "two"];
    $v = $a[1];
    $w = $v;
    $v .= "!";
    return $a[1] . "|" . $w . "|" . $v;
}
// a copy is a separate array once either side is written
function alias_str() {
    $a = ["a", "b"];
    $b = $a;
    $b[0] = "z";
    return $a[0] . $b[0];
}
function nested() {
    $a = [["x", "y"], ["z"]];
    return $a[0][1] . $a[1][0];
}
function upper_elem() {
    $a = ["ab", "cd"];
    return strtoupper($a[0]) . strtolower($a[1]);
}

// outside the subset (string keys, mixed elements, array_sum of strings): the
// whole function stays in the interpreter, and must still be right
function strkeys() {
    $a = ["k" => "v"];
    return $a["k"];
}
function mixed() {
    $a = [1, "x"];
    return count($a);
}
function sum_str() {
    $a = ["1", "2"];
    return array_sum($a);
}
// a read that is missing deoptimises: the interpreter replays it and warns
function missing($n) {
    $a = ["x"];
    $i = $n;
    return $a[$i];
}

var_dump(first(), nth(1), nth(2), nth(5));
var_dump(slen_arg(9), slen_tmp(5));
var_dump(write_then_read(), append_elem(1), append_elem(0));
var_dump(concat_all(7), foreach_join(), foreach_grow());
var_dump(alias_str(), nested(), upper_elem());
var_dump(elem_into_slot(), elem_shared());
var_dump(strkeys(), mixed(), sum_str());
var_dump(missing(0));
var_dump(missing(3));

// foreach over a string-valued, string-keyed array
function fe_str($n) {
    $a = ["x" => "aa", "y" => "bbb"];
    $t = 0;
    for ($i = 0; $i < $n; $i++) { foreach ($a as $v) { $t += strlen($v); } }
    return $t;
}
var_dump(fe_str(3));

// Compile attempts must leave PHP's literal string refcounts intact.
function literal_string_array() {
    return ["different string"];
}
$literal = literal_string_array();
debug_zval_dump($literal);
