<?php
// iters: 2000
$n=2000;
$replacement=range(0,127);
unset($replacement[1]);
$replacement['last']=128;
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $array=range(0,31);
    $removed=array_splice($array,7,3,$replacement);
    unset($array,$removed);
}
echo (hrtime(true)-$t)/$n,"\n";
