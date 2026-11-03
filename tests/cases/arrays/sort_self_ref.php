<?php
// arsort while an element references the sorted array: the table's hash
// index is empty during the sort (HT_HASH_RESET), see bug63882_2
$a = [];
$a['x'] = [1];
$a['y'] = 2;
$a['z'] = 's';
$a[0] =& $a;
arsort($a);
var_export(array_keys($a));
echo "\n";
$b = [5, 6];
$b[0] =& $b;
arsort($b);
echo "ok\n";
