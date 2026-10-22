<?php
// Builtin ZPP fast path: arguments that already have the declared type must
// skip coercion, and the ones that do not must still be coerced or rejected
// exactly like Zend's zend_parse_parameters.
var_dump(strlen("abc"), strlen(123), strlen(1.0), strlen(true), strlen(null));
var_dump(str_repeat("ab", 2), str_repeat("ab", "3"));
var_dump(str_contains("abc", "b"), str_contains("abc", 1));

// callable, object and array declarations still go through the full check
try {
    array_map("not_a_function", [1]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(array_map("strlen", ["a", "bb"]));

// class-typed and mixed params
var_dump(in_array(1, ["1"], false), in_array(1, ["1"], true));
try {
    str_repeat([], 2);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// by-ref params are never coerced here
$n = "5";
var_dump(intval($n), $n);
$arr = [3, 1, 2];
sort($arr);
var_dump($arr);

// named arguments and defaults still fill in
var_dump(str_pad("x", length: 3));
