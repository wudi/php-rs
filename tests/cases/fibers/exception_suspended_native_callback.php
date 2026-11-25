<?php
// An uncaught exception still closes fibres through their PHP finally blocks.
$fiber = new Fiber(function () {
    $values = [1];
    array_walk($values, function () {
        try {
            Fiber::suspend();
        } finally {
            echo "finally\n";
        }
    });
});
$fiber->start();
undefined_suspended_callback_test();
