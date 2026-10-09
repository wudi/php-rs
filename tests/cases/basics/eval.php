<?php
$x = 5;
$r = eval('return $x * 2;');
echo $r, "\n";
eval('$y = "set by eval";');
echo $y, "\n";
$c = 0;
eval('if (true) { $c = 1; }');
echo $c, "\n";
