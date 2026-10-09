<?php
$a = [1, 2];
echo array_push($a, 3, 4), "|", implode(",", $a), "\n";
echo array_pop($a), "|", implode(",", $a), "\n";
echo array_shift($a), "|", implode(",", $a), "\n";
echo array_unshift($a, 0), "|", implode(",", $a), "\n";
$s = [3, 1, 2];
sort($s);
echo implode(",", $s), "|";
rsort($s);
echo implode(",", $s), "\n";
