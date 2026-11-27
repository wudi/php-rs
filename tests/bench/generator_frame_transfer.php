<?php
// iters: 10000
function generatorFrameTransfer($first,$second,$third) {
    $local=$first+$second;
    yield $local;
    yield $local+$third;
    return $local;
}
$n=10000;
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $generator=generatorFrameTransfer(1,2,3);
    $generator->current(); $generator->next(); $generator->next();
}
echo (hrtime(true)-$t)/$n,"\n";
