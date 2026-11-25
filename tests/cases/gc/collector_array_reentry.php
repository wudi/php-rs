<?php
// GC graph bookkeeping must not affect a live shared array when a collected
// owner mutates it during destruction and a by-reference foreach is active.
$shared = [1, 2];
class CollectorArrayOwner {
    public $cycle;
    public $shared;
    public function __construct(&$shared) {
        $this->cycle = $this;
        $this->shared =& $shared;
    }
    public function __destruct() {
        global $shared;
        echo "destructor\n";
        $shared[] = 3;
        unset($shared[0]);
        $shared[1] += 10;
        var_dump($shared);
    }
}
$owner = new CollectorArrayOwner($shared);
unset($owner);
$first = true;
foreach ($shared as &$entry) {
    echo "visit ", $entry, "\n";
    if ($first) {
        $first = false;
        var_dump(gc_collect_cycles());
    }
}
unset($entry);
var_dump($shared);
