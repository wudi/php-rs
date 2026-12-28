<?php
interface MapTag {}
class MapParent implements MapTag {}
class MapChild extends MapParent {}

$key = new MapChild();
$other = clone $key;
$weak = WeakReference::create($key);
$map = new WeakMap();
$map[$key] = null;
$map[$other] = 'other';
$strong = new SplObjectStorage();
$strong[$key] = 'held';
var_dump(get_class($key), get_parent_class($key), is_a($key, MapTag::class),
    is_subclass_of(MapChild::class, MapParent::class, false),
    is_subclass_of($key, MapParent::class), isset($map[$key]), count($map));
unset($key);
var_dump($weak->get() !== null, $strong[$weak->get()], $map[$weak->get()]);
unset($strong[$weak->get()]);
gc_collect_cycles();
var_dump($weak->get(), count($strong), count($map), $map[$other]);
