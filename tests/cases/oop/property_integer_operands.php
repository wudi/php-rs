<?php
class RangeEnd {
    public $limit = 4;
}
class ComputedEnd {
    public function __get($key) { echo "read $key\n"; return 3; }
}
function compareEnds($a, $b, $n) {
    $less = $a->limit < $b->limit;
    $greater = $a->limit >= $b->limit;
    if ($a->limit <= $b->limit) echo "within\n";
    if ($n + 1 > $a->limit) echo "past\n";
    var_dump($less, $greater, $n + 1 < $b->limit);
}
$a = new RangeEnd;
$b = new RangeEnd;
foreach ([1, 4, 8, '3', 9.5, null, 2] as $n) {
    $a->limit = $n;
    compareEnds($a, $b, 3);
}
compareEnds($a, new ComputedEnd, PHP_INT_MAX);
$alias =& $a->limit;
$alias = 7;
compareEnds($a, $b, 7);
function countSteps($a, $b) {
    $n = 0;
    do {
        ++$n;
        if ($n === 75000) $b->limit = 1;
    } while ($a->limit < $b->limit && $n < 90000);
    return $n;
}
$a = new RangeEnd;
for ($i = 0; $i < 2; ++$i) {
    $b->limit = 5;
    var_dump(countSteps($a, $b));
}
