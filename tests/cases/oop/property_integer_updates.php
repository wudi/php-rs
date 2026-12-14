<?php
class Tally {
    public int $count = 2;
    function tick($step) {
        $a = ++$this->count;
        $b = $this->count--;
        $c = $this->count += $step & 3;
        $d = $this->count *= 2;
        $this->count ^= $step;
        var_dump($a, $b, $c, $d, $this->count);
    }
}
class LooseTally { public $count = 2; }
class HookedTally {
    public int $count = 2 {
        get { echo "read\n"; return $this->count; }
        set { echo "write $value\n"; $this->count = $value; }
    }
}
function updateTally($t, $step) {
    $old = $t->count++;
    $after = --$t->count;
    $t->count += $step;
    $a = ($t->count -= 1);
    $b = ($t->count &= 15);
    $c = ($t->count |= 32);
    var_dump($old, $after, $a, $b, $c, $t->count);
}
$t = new Tally;
$u = new LooseTally;
foreach ([1, 2, 3, 4] as $step) {
    $t->tick($step);
    updateTally($t, $step);
    updateTally($u, $step);
}
$r =& $t->count;
$t->tick(5);
updateTally($t, 6);
var_dump($r);
unset($r);
updateTally(new HookedTally, 3);
$u->count = '123';
updateTally($u, 1);
function incrementOne($target) { return $target->count++; }
foreach ([new Tally, new LooseTally] as $target) {
    var_dump(incrementOne($target));
    $target->count = PHP_INT_MAX;
    try { var_dump(incrementOne($target)); }
    catch (Throwable $e) { echo get_class($e), "\n"; }
    var_dump($target->count);
    unset($target->count);
    set_error_handler(function ($level, $message) { echo $message, "\n"; });
    try { var_dump(incrementOne($target)); }
    catch (Throwable $e) { echo get_class($e), "\n"; }
    restore_error_handler();
}
