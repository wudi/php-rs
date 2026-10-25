<?php
// extract()'s modes mirror php_extract_* in array.c:1860-2597: EXTR_SKIP and
// EXTR_IF_EXISTS skip existing names, the prefix modes prefix, EXTR_PREFIX_ALL
// drops an empty key, and the flag/prefix arguments are validated first.
$x = 1;
$arr = ['x' => 'seen', 'y' => 'why', '' => 'blank', 4 => 'four', 'bad name' => 'b'];
var_dump(extract($arr, EXTR_SKIP));
var_dump(extract($arr, EXTR_IF_EXISTS));
var_dump(extract($arr, EXTR_PREFIX_ALL, 'p'));
var_dump(extract($arr, EXTR_PREFIX_INVALID, 'p'));
var_dump(extract($arr, EXTR_PREFIX_SAME, 'p'));
var_dump($x, $p_y, $p_4, $p_bad_name);

try {
    extract($arr, 7);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    extract($arr, EXTR_PREFIX_ALL);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    extract($arr, EXTR_PREFIX_ALL, 'not valid');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
