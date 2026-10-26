<?php
// `list($a, $b) = $scalar` warns "Cannot use <type> as array" once per element
// (Zend's is_list branch of zend_fetch_dimension_address_read); a string
// container warns too, unlike `$s[0]`.
foreach ([20, 1.5, "str", true, false, null] as $v) {
    list($a, $b) = $v;
    var_dump($a, $b);
}
$s = "xy";
var_dump($s[1]);
list($c) = $s;
var_dump($c);
list($d) = [1, 2];
var_dump($d);
[$e, [$f, $g]] = [1, [2, 3]];
var_dump($e, $f, $g);