<?php
// iters: 100000; repeatedly grow one raw output buffer.
$n = 100000;
ob_start();
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    echo 'abcdefgh';
}
$elapsed = hrtime(true) - $start;
$bytes = ob_get_clean();
if (strlen($bytes) !== $n * 8) {
    throw new Exception('output buffer lost bytes');
}
unset($bytes);
echo $elapsed / $n, "\n";
