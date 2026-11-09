<?php
// array_walk_recursive protects ancestors only; siblings that share an
// interned empty table must not look like recursion (array.c:1548).
$e = [];
$a = ["x" => $e, "y" => $e];
array_walk_recursive($a, function (&$v) {});
echo "empty ok\n";

$e2 = [1];
$b = ["x" => $e2, "y" => $e2];
array_walk_recursive($b, function (&$v) { $v++; });
var_dump($b);

$a["x"]["self"] = &$a;
try {
    array_walk_recursive($a, function (&$v) {});
    echo "no recursion\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
