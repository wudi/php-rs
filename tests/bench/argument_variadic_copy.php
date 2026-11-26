<?php
// iters: 10000
function owned_variadic_benchmark(...$values) { return count($values); }
$n=10000;
$values=range(0,31);
$t=hrtime(true);
for($i=0;$i<$n;++$i) owned_variadic_benchmark(...$values);
echo (hrtime(true)-$t)/$n,"\n";
