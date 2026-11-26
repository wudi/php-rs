<?php
// iters: 1000
$n=1000;
$first=range(0,127);
unset($first[1]);
$second=range(128,255);
$third=range(256,383);
$t=hrtime(true);
for($i=0;$i<$n;++$i) { $rows=array_map(null,$first,$second,$third); unset($rows); }
echo (hrtime(true)-$t)/$n,"\n";
