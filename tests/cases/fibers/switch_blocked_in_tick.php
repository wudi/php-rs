<?php
// A tick function may not switch fibers (ZEND_TICKS calls
// zend_fiber_switch_block, zend_vm_def.h:8037), so Fiber::suspend() from one
// raises FiberError.
declare(ticks=1);

register_tick_function(function (): void {
    if (Fiber::getCurrent() !== null) {
        Fiber::suspend();
    }
});

$fiber = new Fiber(function (): void {
    echo "1\n";
    echo "2\n";
});

$fiber->start();
