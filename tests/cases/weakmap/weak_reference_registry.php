<?php
class RegistryKey {}
function watchKey($key) {
    $weak = WeakReference::create($key);
    var_dump($weak === WeakReference::create($key), $weak->get() === $key);
    return $weak;
}

$map = new WeakMap();
$keep = new RegistryKey();
$watch = watchKey($keep);
$map[$keep] = 'stay';
$expired = new WeakMap();
unset($expired);
$other = new RegistryKey();
$map[$other] = 'leave';
$old = watchKey($other);
unset($other);
var_dump($old->get(), count($map), $map[$keep]);

// The first map contains an unrelated key ahead of the cycle. Its clone
// and a second map must all lose their entries when the cycle dies.
$key = new RegistryKey();
$map[$key] = [$key];
$second = new WeakMap();
$second[$key] = $key;
$copy = clone $map;
$cycle = watchKey($key);
unset($key);
gc_collect_cycles();
var_dump($cycle->get(), count($map), count($second), count($copy));
unset($watch);
$again = watchKey($keep);
unset($keep);
var_dump($again->get(), count($map), count($copy));
