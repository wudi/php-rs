<?php
echo strtolower("AbC"), "|", strtoupper("aBc"), "|", strrev("abc"), "\n";
echo substr("hello world", 6), "|", substr("hello", 1, 3), "|", substr("hello", -3), "|", substr("hello", 0, -1), "\n";
echo implode("-", ["a", "b", "c"]), "\n";
print_r(explode(",", "x,y,z"));
echo trim("  hi  "), "|", trim("xxhixx", "x"), "\n";
echo in_array(2, [1, 2, 3]) ? "y" : "n", in_array("2", [1, 2], true) ? "y" : "n", "\n";
echo max(3, 1, 2), " ", min([4, 2, 9]), " ", abs(-5), "\n";
print_r(array_keys(["a" => 1, "b" => 2]));
echo count([]), strlen(""), "\n";
