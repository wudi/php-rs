<?php
// php-src GH-19306: a generator suspended inside a fiber is still CURRENTLY_RUNNING,
// so resuming the delegating generator reports the error instead of stepping
// into the aborted delegate.
class It implements IteratorAggregate
{
    public function getIterator(): Generator
    {
        yield "";
        Fiber::suspend();
    }
}
function g()
{
    yield from new It();
}
$a = g();
$fiber = new Fiber(function () use ($a) {
    echo "Fiber start\n";
    $a->next();
    echo "Fiber return\n";
});
$fiber->start();
echo "Fiber suspended\n";
try {
    $a->next();
} catch (Throwable $t) {
    echo $t->getMessage(), "\n";
}
echo "Destroying fiber\n";
$fiber = null;
echo "Shutdown\n";
