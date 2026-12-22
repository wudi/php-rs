<?php
// A scalar replacement can keep a completed scan. A new alias must invalidate it.
function firstAfterWrite($values) {
    foreach ($values as $value) return $value;
}
function replaceThenPromote($key) {
    $values = range(1, 96);
    if (is_string($key)) {
        unset($values[17]);
        $values[$key] = 0;
    }
    $first = firstAfterWrite($values);
    foreach ([3, false, 2.5, null, 8] as $scalar) {
        $values[$key] = $scalar;
        var_dump(firstAfterWrite($values), $values[$key]);
    }
    $copy = $values;
    $values[$key] = 11;
    firstAfterWrite($values);
    $alias =& $values[$key];
    $alias = new stdClass;
    $alias->self = $alias;
    $weak = WeakReference::create($alias);
    unset($alias);
    $values[2] = 44;
    $fiber = new Fiber(function () use ($values) {
        foreach ($values as $value) {
            gc_collect_cycles();
            Fiber::suspend($value);
            throw new RuntimeException('exit');
        }
    });
    var_dump($fiber->start(), $copy[$key], $first);
    unset($values);
    gc_collect_cycles();
    var_dump($weak->get() !== null);
    try {
        $fiber->resume();
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
    unset($fiber);
    gc_collect_cycles();
    var_dump($weak->get() === null, $copy[$key]);
}
replaceThenPromote(40);
replaceThenPromote('row');
