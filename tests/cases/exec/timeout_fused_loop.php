<?php
// Warm the function before arming the timer. Keep the comparison and body
// on the same source line because the diagnostic can arrive at either.
function timedArrayLoop($count, $values) {
    $total = 0;
    for ($i = 0; $i < $count; ++$i) { $total += $values[$i & 1]; }
    return $total;
}
for ($i = 0; $i < 40; ++$i) {
    if (timedArrayLoop(40, [1, 2]) !== 60) {
        throw new LogicException('Unexpected warmup result');
    }
}
set_time_limit(1);
echo "armed\n";
echo timedArrayLoop(1_000_000_000, [1, 2]), "\n";
