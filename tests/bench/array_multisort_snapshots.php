<?php
// iters: 1000
$n=1000;
$source=range(127,0);
$other=range(0,127);
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $first=$source; $second=$other;
    array_multisort($first,SORT_ASC,SORT_NUMERIC,$second,SORT_DESC,SORT_NUMERIC);
    unset($first,$second);
}
echo (hrtime(true)-$t)/$n,"\n";
