<?php
// iters: 2000
$n=2000;
$names=[];
for($i=0;$i<128;++$i) { $name='snapshot_var'.$i; $$name=$i; $names[]=$name; }
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $data=compact($names);
    extract($data,EXTR_OVERWRITE);
    unset($data);
}
echo (hrtime(true)-$t)/$n,"\n";
