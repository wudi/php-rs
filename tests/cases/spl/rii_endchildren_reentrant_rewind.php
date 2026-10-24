<?php
// RecursiveIteratorIterator: an endChildren() that re-enters rewind() must
// not have its level popped twice (bug69970).
$count = 2;
class R extends RecursiveIteratorIterator {
    function rewind(): void { echo "dummy\n"; }
    function endChildren(): void {
        global $count;
        echo "EC", $this->getDepth(), "\n";
        if (--$count > 0) { echo "parent rewind\n"; parent::rewind(); echo "after parent\n"; }
    }
}
$arr = ["a", ["ba", ["bba", "bbb"]]];
$rit = new R(new RecursiveArrayIterator($arr));
foreach ($rit as $k => $v) { echo ($rit->getDepth()) . "$k=>$v\n"; }
