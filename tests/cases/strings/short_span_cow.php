<?php
// Exercise independent prefix and suffix lengths, including binary keys.
$source = str_repeat("a\0\xffbcd", 15);
$lengths = [0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 23, 31, 32, 33, 64];
$results = [];
foreach ($lengths as $n) {
    $left = substr($source, 1, $n);
    foreach ($lengths as $m) {
        $right = substr($source, 3, $m);
        $key = $left . $right;
        $table = [$key => [$left, $right, $key]];
        $snapshot = $table;
        $table[$key][0] .= $right;
        $table[$key][2] .= $table[$key][2];
        $key .= "!";
        $results[] = [$key, $snapshot, $table];
    }
}
echo count($results), " ", md5(serialize($results)), "\n";

// Retain a string as an array key while its reference is appended to.
$name = substr($source, 2, 15);
$copy = $name;
$alias =& $name;
$map = [$name => &$alias];
$alias .= $copy;
var_dump(bin2hex($map[$copy]), isset($map[$name]), bin2hex($copy));
