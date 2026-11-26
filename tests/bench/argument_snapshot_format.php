<?php
// iters: 2000
$n=2000;
$values=range(0,128);
unset($values[1]);
$format=str_repeat('%d,',128);
$t=hrtime(true);
for($i=0;$i<$n;++$i) { $out=vsprintf($format,$values); unset($out); }
echo (hrtime(true)-$t)/$n,"\n";
