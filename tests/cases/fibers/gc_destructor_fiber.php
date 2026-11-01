<?php
// gc_call_destructors_in_fiber: while a fiber is active, the collector runs
// destructors on its own fiber, so a destructor may suspend. A destructor that
// suspends abandons that fiber; the remaining destructors still run on a new
// one, in root-buffer order.
class Cycle
{
    public static int $n = 0;
    public $self;

    public function __construct()
    {
        $this->self = $this;
    }

    public function __destruct()
    {
        $id = self::$n++;
        echo "$id: start\n";
        if ($id === 0) {
            global $f2;
            $f2 = Fiber::getCurrent();
            Fiber::suspend();
        }
        echo "$id: end\n";
    }
}

$f = new Fiber(function () {
    global $f2;
    new Cycle();
    new Cycle();
    new Cycle();
    gc_collect_cycles();
    $f2->resume();
});

$f->start();
