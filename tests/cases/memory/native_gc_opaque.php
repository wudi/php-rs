<?php
// requires: sqlite3
// These upstream handlers expose no native edges to get_gc. Keep their
// observable behaviour; the request boundary must still release their state.
gc_collect_cycles();
$d = new SQLite3(':memory:');
$s = $d->prepare('SELECT :x');
$x = [$s]; $s->bindParam(':x', $x);
$w = WeakReference::create($s);
unset($d, $s, $x);
var_dump(gc_collect_cycles(), $w->get() !== null);
#[AllowDynamicProperties]
class Period extends DatePeriod {}
$p = new Period(new DateTime('2020-01-01'), new DateInterval('P1D'), 2);
$it = $p->getIterator(); $p->it = $it;
$w = WeakReference::create($p);
unset($p, $it);
var_dump(gc_collect_cycles(), $w->get() !== null);
