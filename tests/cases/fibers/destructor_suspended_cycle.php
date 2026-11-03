<?php
// Fibers in destructors 005: a destructor that suspends abandons its fiber.
// The collector still runs the remaining destructors (in root order), and at
// shutdown the fiber destructor object's own `finally` runs.
register_shutdown_function(function () {
    printf("Shutdown\n");
});

class Cycle
{
    public $self;

    public function __construct(public int $id)
    {
        $this->self = $this;
    }

    public function __destruct()
    {
        printf("%d: Start destruct\n", $this->id);
        try {
            if ($this->id === 0) {
                // collected by GC: the suspending fiber is unreachable
                Fiber::suspend(new stdClass());
            } elseif ($this->id === 1) {
                // destroyed at shutdown: the fiber survives until then
                global $f2;
                $f2 = Fiber::getCurrent();
                Fiber::suspend(new stdClass());
            }
        } finally {
            printf("%d: End destruct\n", $this->id);
        }
    }
}

$refs = [];
$f = new Fiber(function () use (&$refs) {
    $refs[] = WeakReference::create(new Cycle(0));
    $refs[] = WeakReference::create(new Cycle(1));
    $refs[] = WeakReference::create(new Cycle(2));
    gc_collect_cycles();
});

$f->start();

gc_collect_cycles();

foreach ($refs as $id => $ref) {
    printf("%d: %s\n", $id, $ref->get() ? 'Live' : 'Collected');
}
