<?php
// Only the first return can skip the wide expression. A pair of backward
// jumps can reach the second return after the expression has already run.
final class ReturnSlotOwner {
    public function __construct(private string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}
function wideReturn($a, $mode): int {
    $local = new ReturnSlotOwner("local-$mode");
    if ($mode === 0) return func_num_args();
    $sum = 0;
    done:
    if ($mode === 1) return $sum;
    goto work;
    middle:
    goto done;
    work:
    $sum = $a[0] + $a[1] + $a[2] + $a[3] + $a[4] + $a[5] + $a[6] + $a[7]
         + $a[8] + $a[9] + $a[10] + $a[11] + $a[12] + $a[13] + $a[14] + $a[15]
         + $a[16] + $a[17] + $a[18] + $a[19] + $a[20] + $a[21] + $a[22] + $a[23]
         + $a[24] + $a[25] + $a[26] + $a[27] + $a[28] + $a[29] + $a[30] + $a[31];
    if ($mode === 2) {
        $mode = 1;
        goto middle;
    }
    return $sum + 1;
}
function forwardWideReturn($values, $mode): int {
    $caller = new ReturnSlotOwner("caller-$mode");
    return wideReturn($values, $mode);
}
$values = range(1, 32);
foreach ([0, 2, 1, 3, 0] as $mode) {
    var_dump(forwardWideReturn($values, $mode));
}
var_dump(wideReturn($values, 0, 17));
var_dump(wideReturn($values, 0, new ReturnSlotOwner('extra')));
var_dump(wideReturn(mode: 0, a: $values));
