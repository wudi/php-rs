<?php
// iters: 2000
$n=2000;
$random=new Random\Randomizer(new Random\Engine\Mt19937(42));
$source=range(0,127);
unset($source[1]);
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $data=$random->shuffleArray($source);
    unset($data);
}
echo (hrtime(true)-$t)/$n,"\n";
