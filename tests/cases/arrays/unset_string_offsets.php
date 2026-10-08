<?php
$a = [1, 2, 3];
unset($a[1]);
echo count($a), ":", $a[0], $a[2], "\n";
unset($a);
echo isset($a) ? "set" : "unset", "\n";
$s = "hello";
echo $s[0], $s[4], "\n";
$s[0] = "H";
echo $s, "\n";
