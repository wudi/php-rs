<?php
// iters: 500
$n=500;
$first=range(127,0);
$second=range(192,64);
$third=range(160,32);
$t=hrtime(true);
for($i=0;$i<$n;++$i) { $out=array_intersect($first,$second,$third); unset($out); }
echo (hrtime(true)-$t)/$n,"\n";
