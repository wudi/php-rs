<?php
final class TailOwner {
    public static array $log = [];
    public function __construct(private string $label) {}
    public function __destruct() { self::$log[] = $this->label; }
}
function wideRead($a, $mode): int {
    $local = new TailOwner("local-$mode");
    try {
        if ($mode === 0) return func_num_args();
        if ($mode === -1) throw new RuntimeException('early');
    } catch (RuntimeException $e) {
        return strlen($e->getMessage());
    }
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
function forwardWide($a, $mode) {
    $caller = new TailOwner("caller-$mode");
    return wideRead($a, $mode);
}
$values = range(1, 32);
for ($i = 0; $i < 160; ++$i) {
    forwardWide($values, $i % 4);
}
TailOwner::$log = [];
foreach ([0, 2, -1, 1, 3, 0] as $mode) {
    var_dump(forwardWide($values, $mode));
}
var_dump(wideRead($values, 0, 17));
var_dump(wideRead($values, 0, new TailOwner('extra')));
var_dump(wideRead(mode: 0, a: $values));
var_dump(TailOwner::$log);
