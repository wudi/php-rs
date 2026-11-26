<?php
// iters: 10000
$n=10000;
$source=[];
for($i=0;$i<128;++$i) $source['key'.$i]=$i;
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $json=json_encode($source);
    unset($json);
}
echo (hrtime(true)-$t)/$n,"\n";
