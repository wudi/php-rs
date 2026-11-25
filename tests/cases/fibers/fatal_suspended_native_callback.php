<?php
// A fatal ends a suspended callback's native stack without running PHP finally.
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
trigger_error('stop', E_USER_ERROR);
