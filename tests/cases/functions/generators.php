<?php
function gen($from, $to) {
    for ($i = $from; $i <= $to; $i++) {
        yield $i;
    }
    yield 999 => "end";
}
$g = gen(1, 3);
foreach ($g as $k => $v) {
    echo "$k=>$v ";
}
echo "\n";
function nums() { yield 1; yield 2; return 3; }
$g2 = nums();
foreach ($g2 as $v) { echo $v; }
echo " ret=", $g2->getReturn(), "\n";
function inner() { yield "a"; yield "b"; }
function outer() { yield from inner(); yield "c"; }
foreach (outer() as $v) { echo $v; }
echo "\n";
