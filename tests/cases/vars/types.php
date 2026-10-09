<?php
$i = 1; $f = 1.5; $s = "x"; $b = true; $n = null; $a = [1]; $cl = function() {};
echo gettype($i), "|", gettype($f), "|", gettype($s), "|", gettype($b), "|", gettype($n), "|", gettype($a), "|", gettype($cl), "\n";
echo is_int($i) ? "y" : "n", is_string($s) ? "y" : "n", is_numeric("42") ? "y" : "n", is_numeric("4x") ? "y" : "n", "\n";
echo array_key_exists("a", ["a" => 1]) ? "y" : "n", array_key_exists("b", ["a" => 1]) ? "y" : "n", "\n";
echo array_search(2, ["x" => 1, "y" => 2]), "|", (array_search(9, [1]) === false ? "f" : "t"), "\n";
$k = 5;
print_r(compact("k", "missing"));
