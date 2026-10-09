<?php
[$a, $b] = [1, 2];
echo "$a$b\n";
list($c, $d) = [3, 4];
echo "$c$d\n";
["x" => $e, "y" => $f] = ["x" => 5, "y" => 6];
echo "$e$f\n";
foreach ([[1, 2], [3, 4]] as [$p, $q]) {
    echo "$p$q ";
}
echo "\n";
$g = [7, 8];
[$h, , $i] = [9, 10, 11];
echo "$h$i\n";
