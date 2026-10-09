<?php
$a = 1;
start:
echo $a;
$a++;
if ($a < 4) goto start;
echo "\n";
