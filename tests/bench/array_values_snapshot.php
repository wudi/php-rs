<?php
// iters: 10000
$n=10000;
$source=range(0,1023);
unset($source[1]);
$source['extra']=1024;
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $values=array_values($source);
    unset($values);
}
echo (hrtime(true)-$t)/$n,"\n";
