<?php
// iters: 1000
$n=1000;
$source=range(255,0);
unset($source[1]);
$t=hrtime(true);
for($i=0;$i<$n;++$i) { $array=$source; asort($array,SORT_NUMERIC); unset($array); }
echo (hrtime(true)-$t)/$n,"\n";
