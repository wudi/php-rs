<?php
// iters: 10000
function frameSlotTransfer($first,$second,$third) {
    $a=$first+$second; $b=$second+$third; $c=$a+$b;
    return $c+$first;
}
$n=10000;
$t=hrtime(true);
for($i=0;$i<$n;++$i) frameSlotTransfer(1,2,3);
echo (hrtime(true)-$t)/$n,"\n";
