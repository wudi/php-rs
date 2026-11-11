<?php
// requires: sqlite3
function probe($kind) {
    $d = new SQLite3(':memory:');
    $callback = function () use ($d) { return 0; };
    if ($kind === 'function') $d->createFunction('f', $callback);
    if ($kind === 'authorizer') $d->setAuthorizer($callback);
    if ($kind === 'collation') $d->createCollation('c', $callback);
    $w = WeakReference::create($d);
    unset($d, $callback);
    echo $kind, ': ', gc_collect_cycles(), "\n";
    var_dump($w->get() === null);
}
probe('function'); probe('authorizer'); probe('collation');
// Result objects must retain a prepared statement, including its PHP identity.
$d = new SQLite3(':memory:');
$s = $d->prepare('select 42');
$w = WeakReference::create($s);
$a = $s->execute(); $b = $s->execute();
unset($s);
gc_collect_cycles();
var_dump($w->get() !== null, $a->fetchArray(SQLITE3_NUM), $b->fetchArray(SQLITE3_NUM));
unset($a); gc_collect_cycles(); var_dump($w->get() !== null);
unset($b); gc_collect_cycles(); var_dump($w->get() === null);
