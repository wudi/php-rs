<?php
function exerciseMaps() {
    $a = new WeakMap;
    $b = new WeakMap;
    $c = new WeakMap;
    $key = new stdClass;
    $key->self = $key;
    $a[$key] = [$key];
    $b[$key] = $key;
    $c[$key] = 'value';
    $copy = clone $a;
    $weak = WeakReference::create($key);
    unset($b);
    gc_collect_cycles();
    var_dump(count($a), count($c), count($copy), $weak->get() === $key);
    unset($key);
    gc_collect_cycles();
    var_dump(count($a), count($c), count($copy), $weak->get() === null);
    unset($a, $c, $copy);
    $o = new stdClass;
    $o->self = $o;
    unset($o);
    var_dump(gc_collect_cycles());
}
exerciseMaps();
exerciseMaps();
