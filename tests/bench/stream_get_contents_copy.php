<?php
// iters: 100
$data=str_repeat("x\0\xff",11000);
$stream=fopen('php://temp','w+'); fwrite($stream,$data);
$n=100;
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    rewind($stream); $result=stream_get_contents($stream,32743);
}
echo (hrtime(true)-$t)/$n,"\n";
fclose($stream);
