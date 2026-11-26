<?php
// iters: 100000; one resume/suspend round trip per iteration (last terminates).
$n = 100000;
$fiber = new Fiber(function () use ($n) {
    for ($i = 0; $i < $n; ++$i) {
        Fiber::suspend();
    }
});
$fiber->start();
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $fiber->resume();
}
echo (hrtime(true) - $start) / $n, "\n";
