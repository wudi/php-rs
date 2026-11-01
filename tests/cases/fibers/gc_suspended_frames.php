<?php
// A fiber suspended in Fiber::suspend() keeps its frames alive, so objects
// only reachable from them are collected with the fiber (GH-9735). The
// destructor runs at the gc_collect_cycles() that frees the fiber, not later.
class C
{
    public function __destruct()
    {
        echo __METHOD__, "\n";
    }
}

$fiber = new Fiber(function () {
    $c = new C();
    $self = Fiber::getCurrent();
    Fiber::suspend();
});

echo "1\n";
$fiber->start();
gc_collect_cycles();
echo "2\n";
$fiber = null;
gc_collect_cycles();
echo "3\n";
